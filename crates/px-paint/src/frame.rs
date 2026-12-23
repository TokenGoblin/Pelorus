//! Room for the pages in a page's frames, which somebody else draws.
//!
//! A page does not know what the pages in it look like. It leaves room for each
//! ([`FrameSlot`]) and says where that is on the screen ([`shown`]). What it draws over
//! one afterwards, a menu that hangs into it or a banner, is a [`Layer`] of its own
//! ([`over`]), so that whoever has both can put the page in the frame between them.
//!
//! The rasterizer draws on something: every pixel it leaves is solid. A layer is drawn
//! twice, on white and on black, and what differs is what shows through.

use px_dom::NodeId;
use px_layout::geom::{Au, px};
use px_layout::scroll::SpaceId;
use px_layout::turn::Turn;

use crate::display_list::{Color, DisplayList, Item, Rect};
use crate::raster::{Canvas, GlyphSource, PxRect, RasterError, item_extent, rasterize_over};

/// Where the page in a frame goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSlot {
    pub node: NodeId,
    pub space: SpaceId,
    /// Its content box.
    pub content: Rect,
    /// `pointer-events` lets the pointer in.
    pub touchable: bool,
}

impl FrameSlot {
    #[must_use]
    pub(crate) fn shifted(mut self, (dx, dy): (Au, Au)) -> FrameSlot {
        self.content.x += dx;
        self.content.y += dy;
        self
    }
}

/// Whole pixels: a corner and a size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    fn of(r: PxRect) -> Area {
        let n = |v: i64| i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX });
        Area {
            x: n(r.x0),
            y: n(r.y0),
            w: n(r.x1.saturating_sub(r.x0).max(0)),
            h: n(r.y1.saturating_sub(r.y0).max(0)),
        }
    }

    fn rect(self) -> PxRect {
        PxRect {
            x0: i64::from(self.x),
            y0: i64::from(self.y),
            x1: i64::from(self.x) + i64::from(self.w),
            y1: i64::from(self.y) + i64::from(self.h),
        }
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// A frame on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub node: NodeId,
    pub area: Area,
    /// The part of it that nothing cuts off.
    pub seen: Area,
    /// How solid it is.
    pub alpha: u8,
    pub touchable: bool,
    /// What comes after it in the list is over it.
    at: usize,
}

/// Where a frame is that goes at the end of `list` as it is so far, in a window of this
/// size.
#[must_use]
pub fn shown(list: &DisplayList, slot: &FrameSlot, view: (u32, u32)) -> Shown {
    let mut seen = PxRect {
        x0: 0,
        y0: 0,
        x1: i64::from(view.0),
        y1: i64::from(view.1),
    };
    let mut alpha = 255u32;
    // A frame in a box that is turned is where that puts it, and as it is.
    let mut turns: Vec<Turn> = Vec::new();
    let placed = |turns: &[Turn], r: &Rect| {
        let corners = [r.x, r.y, r.x + r.width, r.y + r.height];
        let [left, top, right, bottom] = turns.iter().rev().fold(corners, |r, t| t.around(r));
        crate::raster::snap_rect(&Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    };
    for item in open_at(list, list.items.len()) {
        match item {
            Item::PushClip { rect } => seen = seen.intersect(placed(&turns, &rect)),
            Item::PushRoundedClip { shape } => {
                seen = seen.intersect(placed(&turns, &shape.rect));
            }
            Item::PushTurn { turn } => turns.push(turn),
            Item::PushOpacity { alpha: a } => alpha = (alpha * u32::from(a) + 127) / 255,
            // Of what is done to it only this is done to a frame.
            Item::PushEffect { effect, .. } => {
                let a = list.effects.get(effect as usize).map_or(255, |e| e.alpha);
                alpha = (alpha * u32::from(a) + 127) / 255;
            }
            _ => {}
        }
    }
    let area = placed(&turns, &slot.content);
    seen = seen.intersect(area);
    Shown {
        node: slot.node,
        area: Area::of(area),
        seen: Area::of(seen),
        alpha: alpha as u8,
        touchable: slot.touchable,
        at: list.items.len(),
    }
}

/// The clips and groups that are open before item `at`, outermost first.
fn open_at(list: &DisplayList, at: usize) -> Vec<Item> {
    let mut open = Vec::new();
    for item in list.items.iter().take(at) {
        match item {
            Item::PushClip { .. }
            | Item::PushRoundedClip { .. }
            | Item::PushOpacity { .. }
            | Item::PushTurn { .. }
            | Item::PushEffect { .. } => {
                open.push(*item);
            }
            Item::PopClip | Item::PopOpacity | Item::PopTurn | Item::PopEffect => {
                open.pop();
            }
            _ => {}
        }
    }
    open
}

/// What shows through is not in it: red, green, blue, each times how solid it is, and that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// What `list` draws over a frame after it, where the frame can be seen. `None` when that is
/// nothing.
///
/// # Errors
///
/// As [`rasterize_over`].
pub fn over(
    list: &DisplayList,
    frame: &Shown,
    source: &dyn GlyphSource,
) -> Result<Option<Layer>, RasterError> {
    if frame.seen.is_empty() {
        return Ok(None);
    }
    let seen = frame.seen.rect();
    let later = list.items.get(frame.at..).unwrap_or_default();
    let mut any = false;
    let mut turned = 0_usize;
    let kept: Vec<Item> = open_at(list, frame.at)
        .into_iter()
        .chain(later.iter().copied())
        .filter(|item| {
            match item {
                Item::PushTurn { .. } | Item::PushEffect { .. } => turned += 1,
                Item::PopTurn | Item::PopEffect => turned = turned.saturating_sub(1),
                _ => {}
            }
            // Where things in a turned box, or one with an effect, are is not known here.
            let there =
                turned > 0 || item_extent(list, item).is_none_or(|r| !r.intersect(seen).is_empty());
            any |= there && item_extent(list, item).is_some();
            there
        })
        .collect();
    if !any {
        return Ok(None);
    }
    let mut part = DisplayList {
        items: kept,
        ..list.clone()
    };
    part.shift_all((px(-frame.seen.x), px(-frame.seen.y)));
    let size = (frame.seen.w.unsigned_abs(), frame.seen.h.unsigned_abs());
    layer(&part, size, source).map(|l| Some(l).filter(|l| !l.is_clear()))
}

/// `list` on nothing.
///
/// # Errors
///
/// As [`rasterize_over`].
pub fn layer(
    list: &DisplayList,
    (width, height): (u32, u32),
    source: &dyn GlyphSource,
) -> Result<Layer, RasterError> {
    on_nothing((width, height), |cv| rasterize_over(cv, list, source))
}

/// What `draw` draws, on nothing. It is called twice, with a white canvas and a black one.
pub(crate) fn on_nothing(
    (width, height): (u32, u32),
    mut draw: impl FnMut(&mut Canvas) -> Result<(), RasterError>,
) -> Result<Layer, RasterError> {
    let mut white = Canvas::new(width, height)?;
    let mut black = white.clone();
    for p in black.pixels.as_chunks_mut::<4>().0 {
        *p = [0, 0, 0, 255];
    }
    draw(&mut white)?;
    draw(&mut black)?;
    let mut pixels = black.pixels;
    let on_white = white.pixels.as_chunks::<4>().0;
    for (p, w) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(on_white) {
        let through = (0..3).map(|i| w[i].saturating_sub(p[i])).max();
        p[3] = 255 - through.unwrap_or(0);
        for i in 0..3 {
            p[i] = p[i].min(p[3]);
        }
    }
    Ok(Layer {
        width,
        height,
        pixels,
    })
}

impl Layer {
    pub(crate) fn at(&self, x: i64, y: i64) -> [u8; 4] {
        let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
            return [0; 4];
        };
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        let px = self.pixels.get(i..i + 4);
        px.and_then(|p| p.try_into().ok()).unwrap_or([0; 4])
    }

    /// The colour at a point, in 1/65536 px, from the four pixels around it.
    pub(crate) fn near(&self, u: i64, v: i64) -> [u8; 4] {
        let (x, y) = (u >> 16, v >> 16);
        if x < -1 || y < -1 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return [0; 4];
        }
        let (fu, fv) = (((u >> 8) & 255) as u32, ((v >> 8) & 255) as u32);
        if fu == 0 && fv == 0 {
            return self.at(x, y);
        }
        let (a, b) = (self.at(x, y), self.at(x + 1, y));
        let (c, d) = (self.at(x, y + 1), self.at(x + 1, y + 1));
        std::array::from_fn(|i| {
            let [a, b, c, d] = [a, b, c, d].map(|p| u32::from(p[i]));
            let top = a * (256 - fu) + b * fu;
            let bottom = c * (256 - fu) + d * fu;
            ((top * (256 - fv) + bottom * fv + (1 << 15)) >> 16) as u8
        })
    }

    /// Whether there is nothing in it.
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0)
    }
}

/// Whether everything in `list` is on something solid that covers a window of this size:
/// what is drawn on white is then the same as on nothing.
#[must_use]
pub fn is_solid(list: &DisplayList, (width, height): (u32, u32)) -> bool {
    let covers = |r: &Rect| {
        let r = crate::raster::snap_rect(r);
        r.x0 <= 0 && r.y0 <= 0 && r.x1 >= i64::from(width) && r.y1 >= i64::from(height)
    };
    matches!(
        list.items.first(),
        Some(Item::FillRect { rect, color: Color { a: 255, .. } }) if covers(rect)
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::raster::NoFonts;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x: px(x),
            y: px(y),
            width: px(w),
            height: px(h),
        }
    }

    fn fill(x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) -> Item {
        let [r, g, b, a] = color;
        Item::FillRect {
            rect: rect(x, y, w, h),
            color: Color { r, g, b, a },
        }
    }

    fn slot(x: i32, y: i32, w: i32, h: i32) -> FrameSlot {
        FrameSlot {
            node: px_dom::Arena::new().document(),
            space: SpaceId::DOCUMENT,
            content: rect(x, y, w, h),
            touchable: true,
        }
    }

    const RED: [u8; 4] = [255, 0, 0, 255];

    #[test]
    fn a_layer_keeps_how_much_shows_through() {
        let mut list = DisplayList::new();
        list.push(fill(0, 0, 1, 1, RED));
        list.push(fill(1, 0, 1, 1, [0, 0, 200, 128]));
        let l = layer(&list, (3, 1), &NoFonts).unwrap();
        assert_eq!(l.pixels[..4], RED);
        assert_eq!(l.pixels[4..8], [0, 0, 100, 128]);
        assert_eq!(l.pixels[8..], [0, 0, 0, 0]);
        assert!(!is_solid(&list, (3, 1)));
        assert!(is_solid(&list, (1, 1)));
    }

    #[test]
    fn a_frame_is_cut_off_and_faded_as_the_page_is() {
        let mut list = DisplayList::new();
        list.push(Item::PushClip {
            rect: rect(0, 0, 50, 50),
        });
        list.push(Item::PopClip);
        list.push(Item::PushOpacity { alpha: 128 });
        list.push(Item::PushClip {
            rect: rect(20, 0, 100, 40),
        });
        let s = shown(&list, &slot(10, 10, 60, 60), (75, 100));
        let area = |x, y, w, h| Area { x, y, w, h };
        assert_eq!(s.area, area(10, 10, 60, 60));
        assert_eq!(s.seen, area(20, 10, 50, 30));
        assert_eq!(s.alpha, 128);
    }

    #[test]
    fn what_comes_after_a_frame_is_over_it() {
        let mut list = DisplayList::new();
        list.push(fill(0, 0, 100, 100, [0, 255, 0, 255]));
        let s = shown(&list, &slot(10, 10, 20, 20), (100, 100));
        list.push(fill(50, 50, 9, 9, RED));
        assert_eq!(over(&list, &s, &NoFonts), Ok(None), "it is beside it");
        list.push(fill(0, 0, 12, 100, RED));
        let l = over(&list, &s, &NoFonts).unwrap().unwrap();
        assert_eq!((l.width, l.height), (20, 20));
        assert_eq!(l.pixels[4..8], RED);
        assert_eq!(l.pixels[8..12], [0, 0, 0, 0], "the green is under it");
    }
}
