//! What is done to a group of items once they are drawn ([`Item::PushEffect`]): `filter`,
//! `clip-path`, `mask`, `opacity` and `mix-blend-mode`, in that order (filter-effects-1
//! section 2, css-masking-1 section 2, compositing-1 section 5.1); and to what is behind a box
//! (`backdrop-filter`).
//!
//! The group is drawn by itself, on nothing, and the picture is changed and put on the
//! canvas. All in integers. A picture has the colours times how solid they are.

use px_css::effects::{Colors, ONE};
use px_layout::geom::Au;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use crate::display_list::{DisplayList, ImageData, RoundedRect};
use crate::frame::Layer;
use crate::raster::{
    Canvas, Clip, Drawing, PxRect, RasterError, extent, plot_instead, plot_layer, snap_rect,
};
use crate::shadow;

pub use px_css::effects::{Blend, Composite, Filter, Shadow};

/// Most distinct effects one list may carry.
pub const MAX_EFFECTS: usize = 4096;

/// Most pixels of one group.
const MOST: i64 = 1 << 23;

/// Everything in it is where it is from the point that the item names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    pub filters: Vec<Filter>,
    /// What is outside of it is not drawn.
    pub outline: Option<Polygon>,
    /// The last is on top.
    pub mask: Vec<MaskPart>,
    /// `opacity`.
    pub alpha: u8,
    pub blend: Blend,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Polygon {
    pub corners: Vec<(Au, Au)>,
    pub even_odd: bool,
}

/// A layer of a mask: the group is as solid as this is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskPart {
    /// It has no effects in it.
    pub picture: DisplayList,
    pub composite: Composite,
    pub luminance: bool,
}

impl Effect {
    /// How many pixels away something in the group can show.
    pub(crate) fn reach(&self) -> i64 {
        reach(&self.filters)
    }

    /// It with everything that much larger.
    pub(crate) fn resized(
        &self,
        long: impl Fn(Au) -> Au,
        list: impl Fn(&DisplayList) -> DisplayList,
    ) -> Effect {
        let mut e = self.clone();
        for f in &mut e.filters {
            match f {
                Filter::Blur(b) => *b = long(*b),
                Filter::Shadow(s) => {
                    (s.x, s.y, s.blur) = (long(s.x), long(s.y), long(s.blur));
                }
                Filter::Colors(_) | Filter::Fade(_) => {}
            }
        }
        for c in e.outline.iter_mut().flat_map(|o| &mut o.corners) {
            *c = (long(c.0), long(c.1));
        }
        for m in &mut e.mask {
            m.picture = list(&m.picture);
        }
        e
    }
}

fn reach(filters: &[Filter]) -> i64 {
    let far = |v: Au| i64::from(v.0).abs() / 60 + 1;
    filters
        .iter()
        .map(|f| match f {
            Filter::Blur(b) => blur_reach(*b),
            Filter::Shadow(s) => blur_reach(s.blur) + far(s.x).max(far(s.y)),
            Filter::Colors(_) | Filter::Fade(_) => 0,
        })
        .sum::<i64>()
        .min(4096)
}

/// Shadows count in twice the standard deviation.
fn blur_reach(deviation: Au) -> i64 {
    shadow::reach(i64::from(deviation.0) * 2)
}

pub(crate) fn outset(r: PxRect, by: i64) -> PxRect {
    if r.is_empty() {
        return r;
    }
    PxRect {
        x0: r.x0 - by,
        y0: r.y0 - by,
        x1: r.x1 + by,
        y1: r.y1 + by,
    }
}

fn au(px: i64) -> Au {
    Au(i32::try_from(px * 60).unwrap_or(if px < 0 { i32::MIN } else { i32::MAX }))
}

fn moved(p: (Au, Au), by: (Au, Au)) -> (Au, Au) {
    (
        Au(p.0.0.saturating_add(by.0.0)),
        Au(p.1.0.saturating_add(by.1.0)),
    )
}

/// Draw the items of `part` of `list`, which are in `items`, as `effect` says, through
/// `clip`.
pub(crate) fn draw(
    cv: &mut Canvas,
    clip: &Clip,
    list: &DisplayList,
    (part, items): (std::ops::Range<usize>, PxRect),
    (effect, at): (&Effect, (Au, Au)),
    on: &mut Drawing<'_>,
) -> Result<(), RasterError> {
    let reach = effect.reach();
    let mut seen = clip.rect;
    let mut masks = Vec::new();
    for m in &effect.mask {
        let mut picture = m.picture.clone();
        picture.shift_all(at);
        masks.push((picture, m));
    }
    let mut all = outset(items, reach);
    if !masks.is_empty() {
        let masked = masks.iter().map(|(p, _)| extent(p));
        let masked = masked.filter(|r| !r.is_empty());
        let Some(masked) = masked.reduce(crate::raster::union) else {
            return Ok(());
        };
        seen = seen.intersect(masked);
        all = all.intersect(outset(masked, reach));
    }
    let area = outset(items, reach).intersect(outset(seen, reach));
    let shown = area.intersect(seen);
    if shown.is_empty() || effect.alpha == 0 {
        return Ok(());
    }
    // All of it is drawn and kept, not only what is in sight, where that is not much more: a
    // page that scrolls has the same a moment later.
    let size = |r: PxRect| (r.x1 - r.x0).saturating_mul(r.y1 - r.y0);
    let keep = on.keeps() && size(all) <= KEEP && size(all) / 4 <= size(shown);
    let area = if keep { all } else { area };
    let mut own = crate::turned::resized(list, part, ONE, (Au(0), Au(0)), (Au(0), Au(0)));
    let (w, h) = (area.x1 - area.x0, area.y1 - area.y0);
    let (Ok(wide), Ok(high)) = (u32::try_from(w), u32::try_from(h)) else {
        return Ok(());
    };
    if on.depth >= crate::turned::DEEPEST || w.saturating_mul(h) > MOST {
        return on.draw(cv, &own, clip.clone());
    }
    let to = (au(-area.x0), au(-area.y0));
    own.shift_all(to);
    let place = ((wide, high), moved(at, to));
    let known = keep.then(|| known(&own, effect, place, on.depth)).flatten();
    let layer = match known {
        Some(layer) => layer,
        None => {
            let masks = masks.into_iter().map(|(mut picture, m)| {
                picture.shift_all(to);
                (picture, m)
            });
            let layer = Rc::new(made(&own, effect, place, masks, on)?);
            if keep {
                remember(own, effect, place.1, on.depth, &layer);
            }
            layer
        }
    };
    put(cv, clip, &layer, (area.x0, area.y0), shown, effect.blend);
    Ok(())
}

/// Lay what is in `shown` of a picture at `from` on the canvas.
fn put(cv: &mut Canvas, clip: &Clip, layer: &Layer, from: (i64, i64), shown: PxRect, how: Blend) {
    for y in shown.y0..shown.y1 {
        let (a, b) = clip.plain(y);
        for x in shown.x0..shown.x1 {
            let px = layer.at(x - from.0, y - from.1);
            if px[3] == 0 {
                continue;
            }
            // Most pixels are solid, and on something solid.
            let solid = px[3] == 255 && a <= x && x < b;
            let px = match how {
                Blend::Normal if solid => {
                    cv.set(x, y, px);
                    continue;
                }
                Blend::Normal => px,
                mode => {
                    let under = cv.pixel(x as u32, y as u32).unwrap_or_default();
                    if solid && under[3] == 255 && mode == Blend::Multiply {
                        let times =
                            |i: usize| ((u32::from(px[i]) * u32::from(under[i]) + 127) / 255) as u8;
                        cv.set(x, y, [times(0), times(1), times(2), 255]);
                        continue;
                    }
                    if mode == Blend::PlusLighter {
                        // Not mixed with it but added to it (compositing-2, section 7.7).
                        let sum = std::array::from_fn(|i| px[i].saturating_add(under[i]));
                        plot_instead(cv, clip, x, y, sum);
                        continue;
                    }
                    mixed(mode, px, under)
                }
            };
            plot_layer(cv, clip, x, y, px);
        }
    }
}

/// Draw `own`, and do to it as `effect` says but for how it is laid on what is under it.
fn made<'a>(
    own: &DisplayList,
    effect: &Effect,
    ((wide, high), at): Place,
    masks: impl Iterator<Item = (DisplayList, &'a MaskPart)>,
    on: &mut Drawing<'_>,
) -> Result<Layer, RasterError> {
    on.depth += 1;
    let layer = crate::frame::on_nothing((wide, high), |cv| {
        let whole = Clip::of(cv);
        on.draw(cv, own, whole)
    });
    on.depth -= 1;
    let mut layer = layer?;
    apply(&mut layer, &effect.filters);

    let mut solid = vec![u32::from(effect.alpha); layer.pixels.len() / 4];
    if let Some(outline) = &effect.outline {
        let corners = outline.corners.iter();
        let corners: Vec<_> = corners.map(|c| moved(*c, at)).collect();
        times(&mut solid, &covered(&corners, outline.even_odd, wide, high));
    }
    let mut mask: Option<Vec<u8>> = None;
    for (picture, m) in masks {
        let drawn = crate::frame::on_nothing((wide, high), |cv| {
            let whole = Clip::of(cv);
            on.draw(cv, &picture, whole)
        })?;
        let top = drawn.pixels.as_chunks::<4>().0.iter().map(|p| {
            if m.luminance {
                let [r, g, b, _] = p.map(u32::from);
                ((r * 13933 + g * 46871 + b * 4732 + (1 << 15)) >> 16) as u8
            } else {
                p[3]
            }
        });
        mask = Some(match mask {
            None => top.collect(),
            Some(under) => top
                .zip(under)
                .map(|(a, b)| composite(m.composite, a, b))
                .collect(),
        });
    }
    if let Some(mask) = mask {
        times(&mut solid, &mask);
    }
    for (p, s) in layer.pixels.as_chunks_mut::<4>().0.iter_mut().zip(solid) {
        if s < 255 {
            *p = p.map(|v| ((u32::from(v) * s + 127) / 255) as u8);
        }
    }
    Ok(layer)
}

/// How large a picture is, and where in it the point is that an effect is from.
type Place = ((u32, u32), (Au, Au));

/// Most pixels of a picture that is kept, and bytes of all of them with what is in them.
const KEEP: i64 = 1 << 20;
const KEPT: usize = 48 << 20;

/// A group as it was drawn. Whatever is the same in all of this looks the same.
struct Known {
    /// Without its pictures.
    own: DisplayList,
    /// They are the page's to keep. As long as these are held, no other is at their address.
    pictures: Vec<Weak<ImageData>>,
    effect: Effect,
    at: (Au, Au),
    depth: usize,
    layer: Rc<Layer>,
    bytes: usize,
}

thread_local! {
    /// The one used last is at the end.
    static GROUPS: RefCell<Vec<Known>> = const { RefCell::new(Vec::new()) };
}

fn known(own: &DisplayList, effect: &Effect, (size, at): Place, depth: usize) -> Option<Rc<Layer>> {
    GROUPS.with(|g| {
        let mut g = g.try_borrow_mut().ok()?;
        let found = g.iter().rposition(|k| {
            (k.layer.width, k.layer.height) == size
                && (k.at, k.depth) == (at, depth)
                && k.pictures.len() == own.images.len()
                && k.pictures
                    .iter()
                    .zip(&own.images)
                    .all(|(a, b)| std::ptr::eq(a.as_ptr(), Arc::as_ptr(b)))
                && (&k.own.items, &k.own.glyphs) == (&own.items, &own.glyphs)
                && (&k.own.gradients, &k.own.effects) == (&own.gradients, &own.effects)
                && k.effect == *effect
        });
        let k = g.remove(found?);
        let layer = Rc::clone(&k.layer);
        g.push(k);
        Some(layer)
    })
}

fn remember(mut own: DisplayList, effect: &Effect, at: (Au, Au), depth: usize, layer: &Rc<Layer>) {
    let pictures = own.images.drain(..).map(|i| Arc::downgrade(&i)).collect();
    let bytes = layer.pixels.len();
    GROUPS.with(|g| {
        let Ok(mut g) = g.try_borrow_mut() else {
            return;
        };
        let mut room = KEPT.saturating_sub(bytes);
        // The oldest go, if there are too many.
        let kept = g.iter().rev().take_while(|k| {
            let fits = k.bytes <= room;
            room = room.saturating_sub(k.bytes);
            fits
        });
        let gone = g.len() - kept.count();
        g.drain(..gone);
        if bytes <= KEPT {
            g.push(Known {
                own,
                pictures,
                effect: effect.clone(),
                at,
                depth,
                layer: Rc::clone(layer),
                bytes,
            });
        }
    });
}

/// Do to what is on the canvas in `shape` as `filters` say.
pub(crate) fn behind(cv: &mut Canvas, clip: &Clip, shape: &RoundedRect, filters: &[Filter]) {
    let shown = snap_rect(&shape.rect).intersect(clip.rect);
    if shown.is_empty() {
        return;
    }
    let area = outset(shown, reach(filters));
    let (w, h) = (area.x1 - area.x0, area.y1 - area.y0);
    let (Ok(width), Ok(height)) = (u32::try_from(w), u32::try_from(h)) else {
        return;
    };
    if w.saturating_mul(h) > MOST {
        return;
    }
    // Past the edge of the canvas is what is at its edge, so that nothing dark comes in.
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    let most = (i64::from(cv.width) - 1, i64::from(cv.height) - 1);
    for y in area.y0..area.y1 {
        let y = y.clamp(0, most.1);
        let one = |x: i64| cv.pixel(x as u32, y as u32).unwrap_or([255; 4]);
        let (a, b) = (
            area.x0.clamp(0, cv.width.into()),
            area.x1.clamp(0, cv.width.into()),
        );
        for _ in area.x0..a {
            pixels.extend_from_slice(&one(0));
        }
        pixels.extend_from_slice(cv.part(y, a, b));
        for _ in b..area.x1 {
            pixels.extend_from_slice(&one(most.0));
        }
    }
    let mut layer = Layer {
        width,
        height,
        pixels,
    };
    let solid = pixels_are_solid(&layer);
    apply(&mut layer, filters);
    let clip = clip.within(shape);
    for y in shown.y0..shown.y1 {
        let (a, b) = clip.plain(y);
        for x in shown.x0..shown.x1 {
            let mut px = layer.at(x - area.x0, y - area.y0);
            if px[3] == 255 && a <= x && x < b {
                cv.set(x, y, px);
                continue;
            }
            if !solid {
                plot_instead(cv, &clip, x, y, px);
                continue;
            }
            // What is made to show through shows what was there.
            if px[3] > 0 && px[3] < 255 && !filters.iter().any(|f| matches!(f, Filter::Fade(_))) {
                let a = u32::from(px[3]);
                px = px.map(|v| ((u32::from(v) * 255 + a / 2) / a).min(255) as u8);
            }
            plot_layer(cv, &clip, x, y, px);
        }
    }
}

fn pixels_are_solid(layer: &Layer) -> bool {
    let pixels = layer.pixels.as_chunks::<4>().0;
    pixels.iter().all(|p| p[3] == 255)
}

fn times(solid: &mut [u32], by: &[u8]) {
    for (s, b) in solid.iter_mut().zip(by) {
        *s = (*s * u32::from(*b) + 127) / 255;
    }
}

/// How solid a layer of a mask on another is (css-masking-1, section 6.10).
fn composite(how: Composite, a: u8, b: u8) -> u8 {
    let (a, b) = (u32::from(a), u32::from(b));
    let both = (a * b + 127) / 255;
    (match how {
        Composite::Add => a + b - both,
        Composite::Subtract => a - both,
        Composite::Intersect => both,
        Composite::Exclude => (a + b).saturating_sub(2 * both),
    })
    .min(255) as u8
}

fn apply(layer: &mut Layer, filters: &[Filter]) {
    for f in filters {
        match f {
            Filter::Colors(m) => colors(layer, m),
            Filter::Fade(by) => {
                let by = i64::from((*by).clamp(0, ONE));
                for v in &mut layer.pixels {
                    *v = ((i64::from(*v) * by + i64::from(ONE / 2)) >> 16) as u8;
                }
            }
            Filter::Blur(deviation) => blur(layer, *deviation),
            Filter::Shadow(s) => cast(layer, s),
        }
    }
}

fn colors(layer: &mut Layer, m: &Colors) {
    let full = 255i64;
    for p in layer.pixels.as_chunks_mut::<4>().0 {
        let a = i64::from(p[3]);
        if a == 0 {
            continue;
        }
        // Both the colours and what comes out are times how solid it is.
        let was = [p[0], p[1], p[2]].map(i64::from);
        for (v, row) in p.iter_mut().zip(m) {
            let [r, g, b, more] = row.map(i64::from);
            let sum = was[0] * r + was[1] * g + was[2] * b + more * a;
            *v = ((sum + i64::from(ONE / 2)) >> 16).clamp(0, a.min(full)) as u8;
        }
    }
}

fn blur(layer: &mut Layer, deviation: Au) {
    let amount = i64::from(deviation.0) * 2;
    if shadow::reach(amount) == 0 {
        return;
    }
    let own = layer.pixels.as_chunks::<4>().0.iter();
    let mut plane: Vec<_> = own.map(|p| p.map(|v| u32::from(v) << 8)).collect();
    shadow::blur_picture(&mut plane, layer.width as usize, amount);
    let own = layer.pixels.as_chunks_mut::<4>().0.iter_mut();
    for (p, v) in own.zip(&plane) {
        *p = v.map(|v| ((v + 128) >> 8).min(255) as u8);
    }
    // Rounding can leave a colour a little over how solid it is.
    for p in layer.pixels.as_chunks_mut::<4>().0 {
        for i in 0..3 {
            p[i] = p[i].min(p[3]);
        }
    }
}

/// The picture on its own shadow.
fn cast(layer: &mut Layer, s: &Shadow) {
    let (dx, dy) = (
        crate::raster::snap(i64::from(s.x.0)),
        crate::raster::snap(i64::from(s.y.0)),
    );
    let mut under = Layer {
        width: layer.width,
        height: layer.height,
        pixels: vec![0; layer.pixels.len()],
    };
    let [r, g, b, a] = s.color.map(u32::from);
    let w = i64::from(layer.width.max(1));
    for (i, p) in under.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i as i64 % w, i as i64 / w);
        let solid = (u32::from(layer.at(x - dx, y - dy)[3]) * a + 127) / 255;
        *p = [r, g, b, 255].map(|c| ((c * solid + 127) / 255) as u8);
    }
    blur(&mut under, s.blur);
    let own = layer.pixels.as_chunks_mut::<4>().0.iter_mut();
    for (p, u) in own.zip(under.pixels.as_chunks::<4>().0) {
        let through = 255 - u32::from(p[3]);
        for (v, u) in p.iter_mut().zip(u) {
            *v = (u32::from(*v) + (u32::from(*u) * through + 127) / 255).min(255) as u8;
        }
    }
}

/// How much of each pixel of a picture is inside: four lines a pixel, each as wide as it is.
fn covered(corners: &[(Au, Au)], even_odd: bool, width: u32, height: u32) -> Vec<u8> {
    const LINES: i64 = 4;
    let (w, h) = (i64::from(width), i64::from(height));
    let mut out = Vec::with_capacity((w * h) as usize);
    let edges: Vec<[i64; 4]> = corners
        .iter()
        .zip(corners.iter().cycle().skip(1))
        .map(|(a, b)| [a.0.0, a.1.0, b.0.0, b.1.0].map(i64::from))
        .filter(|[_, y0, _, y1]| y0 != y1)
        .collect();
    let mut row = vec![0i64; w as usize];
    let mut across: Vec<(i64, i32)> = Vec::new();
    for y in 0..h {
        row.fill(0);
        for line in 0..LINES {
            // Halfway between, so none is on a corner that is a whole 1/60 px.
            let at = (y * 60 * 2 * LINES) + (2 * line + 1) * 60;
            across.clear();
            across.extend(edges.iter().filter_map(|[x0, y0, x1, y1]| {
                let (a, b) = (y0 * 2 * LINES, y1 * 2 * LINES);
                let down = a <= at && at < b;
                let up = b <= at && at < a;
                (down || up).then(|| {
                    let x = x0 + (x1 - x0) * (at - a) / (b - a);
                    (x, if down { 1 } else { -1 })
                })
            }));
            across.sort_unstable();
            let mut inside = 0;
            for pair in across.windows(2) {
                let [(from, turn), (to, _)] = pair else {
                    continue;
                };
                inside += turn;
                let is_in = if even_odd {
                    inside % 2 != 0
                } else {
                    inside != 0
                };
                if !is_in {
                    continue;
                }
                let (from, to) = ((*from).clamp(0, w * 60), (*to).clamp(0, w * 60));
                let (first, last) = (from / 60, (to + 59) / 60);
                for px in first..last {
                    let part = to.min((px + 1) * 60) - from.max(px * 60);
                    if let Some(v) = row.get_mut(px as usize) {
                        *v += part.max(0);
                    }
                }
            }
        }
        out.extend(
            row.iter()
                .map(|v| ((v * 255 + 30 * LINES) / (60 * LINES)).min(255) as u8),
        );
    }
    out
}

/// What a pixel of a picture comes to with what is under it, as far as there is something
/// (compositing-1, section 10). The colours of both are times how solid they are.
pub(crate) fn mixed(mode: Blend, px: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    let there = u32::from(under[3]);
    if there == 0 || px[3] == 0 {
        return px;
    }
    let div255 = |v: u32| (v + 127) / 255;
    let of = |c: u8| ((u32::from(c) * 255 + there / 2) / there).min(255) as u8;
    let with = blended(mode, px, [of(under[0]), of(under[1]), of(under[2])]);
    let one = |p: u8, m: u8| {
        let (p, m) = (u32::from(p) * (255 - there), u32::from(m) * there);
        (div255(p) + div255(m)).min(255) as u8
    };
    [
        one(px[0], with[0]),
        one(px[1], with[1]),
        one(px[2], with[2]),
        px[3],
    ]
}

/// What a pixel of a picture comes to with what is under it, which is solid: a pixel that is
/// put over it as any (compositing-1, section 10).
fn blended(mode: Blend, px: [u8; 4], under: [u8; 3]) -> [u8; 4] {
    let a = i32::from(px[3]);
    let own = [px[0], px[1], px[2]].map(|v| ((i32::from(v) * 255 + a / 2) / a.max(1)).min(255));
    let back = under.map(i32::from);
    let mixed: [i32; 3] = match mode {
        Blend::Hue => bright(vivid(own, spread(back)), light(back)),
        Blend::Saturation => bright(vivid(back, spread(own)), light(back)),
        Blend::Color => bright(own, light(back)),
        Blend::Luminosity => bright(back, light(own)),
        _ => std::array::from_fn(|i| one(mode, back[i], own[i])),
    };
    let [r, g, b] = mixed.map(|v| ((v.clamp(0, 255) * a + 127) / 255) as u8);
    [r, g, b, px[3]]
}

fn one(mode: Blend, b: i32, s: i32) -> i32 {
    let times = |x: i32, y: i32| (x * y + 127) / 255;
    let screen = |x: i32, y: i32| x + y - times(x, y);
    let hard = |b: i32, s: i32| {
        if s * 2 <= 255 {
            times(b, 2 * s)
        } else {
            screen(b, 2 * s - 255)
        }
    };
    match mode {
        Blend::Multiply => times(b, s),
        Blend::Screen => screen(b, s),
        Blend::Overlay => hard(s, b),
        Blend::HardLight => hard(b, s),
        Blend::Darken => b.min(s),
        Blend::Lighten => b.max(s),
        Blend::ColorDodge => match (b, 255 - s) {
            (0, _) => 0,
            (_, 0) => 255,
            (b, left) => (b * 255 / left).min(255),
        },
        Blend::ColorBurn => match (255 - b, s) {
            (0, _) => 255,
            (_, 0) => 0,
            (left, s) => 255 - (left * 255 / s).min(255),
        },
        Blend::SoftLight => {
            if s * 2 <= 255 {
                b - times(times(255 - 2 * s, b), 255 - b)
            } else {
                let d = if b * 4 <= 255 {
                    // ((16 b - 12) b + 4) b
                    let v = i64::from(b);
                    i32::try_from(((16 * v - 12 * 255) * v / 255 + 4 * 255) * v / 255)
                        .unwrap_or(255)
                } else {
                    (b * 255).isqrt()
                };
                b + times(2 * s - 255, d - b)
            }
        }
        Blend::Difference => (b - s).abs(),
        Blend::Exclusion => b + s - 2 * times(b, s),
        Blend::PlusLighter => (b + s).min(255),
        _ => s,
    }
}

fn light([r, g, b]: [i32; 3]) -> i32 {
    (r * 30 + g * 59 + b * 11 + 50) / 100
}

fn spread(c: [i32; 3]) -> i32 {
    c.iter().max().unwrap_or(&0) - c.iter().min().unwrap_or(&0)
}

/// The colour with its lightness made `to`.
fn bright(c: [i32; 3], to: i32) -> [i32; 3] {
    let by = to - light(c);
    let c = c.map(|v| v + by);
    let (l, low, high) = (
        light(c),
        c.iter().copied().min().unwrap_or(0),
        c.iter().copied().max().unwrap_or(0),
    );
    c.map(|v| {
        if low < 0 && l > low {
            l + (v - l) * l / (l - low)
        } else if high > 255 && high > l {
            l + (v - l) * (255 - l) / (high - l)
        } else {
            v
        }
    })
}

/// The colour with its saturation made `to`.
fn vivid(c: [i32; 3], to: i32) -> [i32; 3] {
    let low = c.iter().copied().min().unwrap_or(0);
    let had = spread(c);
    if had == 0 {
        return [0; 3];
    }
    c.map(|v| (v - low) * to / had)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::display_list::{Color, Item, Rect};
    use crate::raster::GlyphSource;
    use crate::raster::rasterize;
    use px_layout::geom::px;

    const WHITE: [u8; 4] = [255; 4];

    fn fill(x: i32, y: i32, w: i32, h: i32, [r, g, b, a]: [u8; 4]) -> Item {
        let rect = Rect {
            x: px(x),
            y: px(y),
            width: px(w),
            height: px(h),
        };
        Item::FillRect {
            rect,
            color: Color { r, g, b, a },
        }
    }

    /// `items` with `effect`, on white with `under` on it.
    fn shown(under: &[Item], items: &[Item], effect: Effect) -> Canvas {
        let mut list = DisplayList::new();
        list.items.extend(under);
        let effect = list.add_effect(effect).unwrap();
        list.push(Item::PushEffect {
            effect,
            at: (px(0), px(0)),
        });
        list.items.extend(items);
        list.push(Item::PopEffect);
        assert!(list.clips_balanced());
        rasterize(&list, 20, 20).unwrap()
    }

    fn whole() -> Effect {
        Effect {
            alpha: 255,
            ..Effect::default()
        }
    }

    fn filtered(filters: Vec<Filter>) -> Effect {
        Effect { filters, ..whole() }
    }

    /// Fonts that are the same from one picture to the next, so that groups are kept.
    struct Lasting;

    impl GlyphSource for Lasting {
        fn units_per_em(&self, _: crate::display_list::FontId) -> Option<u32> {
            None
        }
        fn outline(
            &self,
            _: crate::display_list::FontId,
            _: u32,
        ) -> Option<Vec<crate::glyph::PathCmd>> {
            None
        }
        fn is_lasting(&self) -> bool {
            true
        }
    }

    /// Wherever a page is scrolled to, a group that was kept looks as if it was drawn anew,
    /// and one with something else in it is.
    #[test]
    fn a_group_is_kept_and_nobody_sees_it() {
        let all = |y: i32, last: [u8; 4], fade: i32| {
            let effect = Effect {
                filters: vec![
                    Filter::Blur(px(1)),
                    Filter::Shadow(Shadow {
                        x: px(3),
                        y: px(2),
                        blur: px(1),
                        color: [0, 0, 90, 200],
                    }),
                    Filter::Fade(fade),
                ],
                outline: Some(Polygon {
                    corners: vec![(px(0), px(-9)), (px(30), px(-3)), (px(9), px(30))],
                    even_odd: false,
                }),
                blend: Blend::Multiply,
                ..whole()
            };
            let mut list = DisplayList::new();
            list.push(fill(0, 0, 24, 40, [200, 230, 250, 255]));
            list.effects.push(std::sync::Arc::new(effect));
            list.push(Item::PushEffect {
                effect: 0,
                at: (px(4), px(y)),
            });
            list.push(fill(5, y + 2, 12, 9, [250, 60, 9, 255]));
            list.push(fill(9, y + 6, 14, 5, last));
            list.push(Item::PopEffect);
            list
        };
        let held = || GROUPS.with(|g| g.borrow().len());
        for (color, fade, new) in [
            ([0, 200, 0, 255], ONE, 1),
            ([0, 200, 1, 255], ONE, 2),
            ([0, 200, 0, 255], ONE / 2, 3),
            ([0, 200, 0, 255], ONE, 3),
        ] {
            for y in [10, 11, 3, -4, 27, 10] {
                let list = all(y, color, fade);
                let kept = crate::raster::rasterize_with(&list, 32, 40, &Lasting).unwrap();
                assert!(
                    kept == crate::raster::rasterize(&list, 32, 40).unwrap(),
                    "{y}"
                );
            }
            assert_eq!(held(), new);
        }
    }

    #[test]
    fn an_effect_of_nothing_changes_nothing() {
        let items = [
            fill(2, 2, 9, 9, [200, 30, 7, 130]),
            fill(5, 5, 9, 9, [0, 90, 255, 255]),
        ];
        let mut plain = DisplayList::new();
        plain.items.extend(items);
        let plain = rasterize(&plain, 20, 20).unwrap();
        let through = shown(&[], &items, whole());
        for (a, b) in plain.pixels.iter().zip(&through.pixels) {
            assert!(a.abs_diff(*b) <= 1);
        }
    }

    #[test]
    fn colours_come_from_a_table_and_what_is_clear_stays_so() {
        // Red to the three, and a half more of full to blue.
        let m = [[ONE, 0, 0, 0], [ONE, 0, 0, 0], [ONE, 0, 0, ONE / 2]];
        let c = shown(
            &[],
            &[
                fill(0, 0, 5, 5, [100, 0, 9, 255]),
                fill(5, 0, 5, 5, [100, 0, 9, 128]),
            ],
            filtered(vec![Filter::Colors(m)]),
        );
        assert_eq!(c.pixel(1, 1), Some([100, 100, 228, 255]));
        let half = c.pixel(6, 1).unwrap();
        assert!(
            half[0].abs_diff(177) <= 1 && half[2].abs_diff(241) <= 1,
            "{half:?}"
        );
        assert_eq!(c.pixel(12, 12), Some(WHITE));
    }

    #[test]
    fn a_blur_spreads_and_keeps_how_much_there_is() {
        let dot = [fill(8, 8, 4, 4, [0, 0, 0, 255])];
        let c = shown(&[], &dot, filtered(vec![Filter::Blur(px(1))]));
        let dark = |c: &Canvas| -> u32 {
            let px = c.pixels.as_chunks::<4>().0.iter();
            px.map(|p| u32::from(255 - p[0])).sum()
        };
        assert!(dark(&c).abs_diff(16 * 255) < 160, "{}", dark(&c));
        let at = |x, y| c.pixel(x, y).unwrap()[0];
        assert!(at(7, 10) < 250 && at(9, 9) > 0 && at(9, 9) < at(7, 10));
        // The same from every side.
        assert_eq!((at(6, 9), at(13, 10)), (at(9, 6), at(10, 13)));
        assert_eq!(at(2, 2), 255);
    }

    #[test]
    fn a_shadow_is_under_what_casts_it() {
        let cast = Shadow {
            x: px(3),
            y: px(2),
            blur: Au(0),
            color: [0, 0, 255, 255],
        };
        let c = shown(
            &[],
            &[fill(2, 2, 5, 5, [255, 0, 0, 255])],
            filtered(vec![Filter::Shadow(cast)]),
        );
        assert_eq!(c.pixel(5, 5), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(9, 8), Some([0, 0, 255, 255]));
        assert_eq!(c.pixel(2, 8), Some(WHITE));
    }

    #[test]
    fn only_what_is_in_a_polygon_is_seen() {
        let black = [fill(0, 0, 20, 20, [0, 0, 0, 255])];
        let outline = Polygon {
            corners: vec![
                (px(0), px(0)),
                (px(10), px(0)),
                (px(10), px(10)),
                (px(0), px(10)),
            ],
            even_odd: false,
        };
        let c = shown(
            &[],
            &black,
            Effect {
                outline: Some(outline),
                ..whole()
            },
        );
        assert_eq!(c.pixel(9, 9), Some([0, 0, 0, 255]));
        assert_eq!((c.pixel(10, 9), c.pixel(9, 10)), (Some(WHITE), Some(WHITE)));
        // Half of a pixel is half there, and what is gone round twice is a hole or not.
        let corners = |x: i32| [(x, 0), (x + 90, 0), (x + 90, 90), (x, 90)];
        let of = |c: &[(i32, i32)]| c.iter().map(|(x, y)| (Au(*x), Au(*y))).collect::<Vec<_>>();
        assert_eq!(covered(&of(&corners(0)), false, 2, 2), [255, 128, 128, 64]);
        let twice = [corners(0), corners(0)].concat();
        assert_eq!(covered(&of(&twice), false, 1, 1), [255]);
        assert_eq!(covered(&of(&twice), true, 1, 1), [0]);
    }

    #[test]
    fn a_mask_says_how_solid_it_is() {
        let part = |x, w, a, composite| {
            let mut picture = DisplayList::new();
            picture.push(fill(x, 0, w, 20, [9, 9, 9, a]));
            MaskPart {
                picture,
                composite,
                luminance: false,
            }
        };
        let black = [fill(0, 0, 20, 20, [0, 0, 0, 255])];
        let with = |mask| shown(&[], &black, Effect { mask, ..whole() });
        let row = |c: &Canvas| [1, 7, 12, 18].map(|x| c.pixel(x, 3).unwrap()[0]);
        assert_eq!(
            row(&with(vec![part(0, 10, 255, Composite::Add)])),
            [0, 0, 255, 255]
        );
        assert_eq!(
            row(&with(vec![part(0, 10, 128, Composite::Add)])),
            [127, 127, 255, 255]
        );
        let two = |how| {
            row(&with(vec![
                part(0, 10, 255, Composite::Add),
                part(5, 10, 255, how),
            ]))
        };
        assert_eq!(two(Composite::Add), [0, 0, 0, 255]);
        assert_eq!(two(Composite::Intersect), [255, 0, 255, 255]);
        assert_eq!(two(Composite::Exclude), [0, 255, 0, 255]);
        assert_eq!(two(Composite::Subtract), [255, 255, 0, 255]);
        // A picture that did not come hides all.
        let none = MaskPart {
            picture: DisplayList::new(),
            composite: Composite::Add,
            luminance: false,
        };
        assert_eq!(row(&with(vec![none])), [255; 4]);
    }

    #[test]
    fn colours_mix_with_what_is_under_them() {
        let under = [fill(0, 0, 20, 20, [200, 100, 50, 255])];
        let own = [fill(0, 0, 20, 20, [100, 200, 255, 255])];
        let with = |blend| {
            let c = shown(&under, &own, Effect { blend, ..whole() });
            let [r, g, b, _] = c.pixel(3, 3).unwrap();
            [r, g, b]
        };
        assert_eq!(with(Blend::Normal), [100, 200, 255]);
        assert_eq!(with(Blend::Multiply), [78, 78, 50]);
        assert_eq!(with(Blend::Screen), [222, 222, 255]);
        assert_eq!(with(Blend::Darken), [100, 100, 50]);
        assert_eq!(with(Blend::Lighten), [200, 200, 255]);
        assert_eq!(with(Blend::Difference), [100, 100, 205]);
        assert_eq!(with(Blend::PlusLighter), [255; 3]);
        // The lightness of one and the colour of the other.
        let own = light([100, 200, 255]);
        let was = light([200, 100, 50]);
        let of = |c: [u8; 3]| light(c.map(i32::from));
        assert!((of(with(Blend::Luminosity)) - own).abs() <= 2);
        assert!((of(with(Blend::Color)) - was).abs() <= 2);
        // None leaves what a colour can be, however solid it is.
        let all = [
            Blend::Overlay,
            Blend::ColorDodge,
            Blend::ColorBurn,
            Blend::HardLight,
            Blend::SoftLight,
            Blend::Exclusion,
            Blend::Hue,
            Blend::Saturation,
        ];
        for mode in all {
            for v in [0u8, 1, 77, 128, 254, 255] {
                for a in [1u8, 90, 255] {
                    let own = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
                    let px = blended(mode, [own(v), own(255 - v), 0, a], [v, 3, 255 - v]);
                    assert!(px[..3].iter().all(|c| *c <= a), "{mode:?} {px:?}");
                }
            }
        }
    }

    #[test]
    fn what_is_behind_is_blurred_only_there() {
        let mut list = DisplayList::new();
        list.push(fill(0, 0, 10, 20, [0, 0, 0, 255]));
        let effect = list
            .add_effect(filtered(vec![Filter::Blur(px(2))]))
            .unwrap();
        list.push(Item::Behind {
            shape: RoundedRect::new(
                Rect {
                    x: px(0),
                    y: px(0),
                    width: px(20),
                    height: px(10),
                },
                [crate::display_list::Corner::SQUARE_CORNER; 4],
            ),
            effect,
        });
        let c = rasterize(&list, 20, 20).unwrap();
        let at = |x, y| c.pixel(x, y).unwrap()[0];
        assert!(at(9, 5) > 60 && at(10, 5) < 195);
        assert_eq!((at(9, 15), at(10, 15)), (0, 255));
        // What is past the edge of the window is not dark, nor light.
        assert_eq!((at(0, 0), at(19, 0)), (0, 255));
    }

    #[test]
    fn a_list_with_a_mask_that_has_effects_is_refused() {
        let mut picture = DisplayList::new();
        picture.add_effect(whole());
        let mut list = DisplayList::new();
        list.add_effect(Effect {
            mask: vec![MaskPart {
                picture,
                composite: Composite::Add,
                luminance: false,
            }],
            ..whole()
        });
        assert!(list.validate().is_err());
        let mut list = DisplayList::new();
        list.push(Item::PushEffect {
            effect: 0,
            at: (px(0), px(0)),
        });
        list.push(Item::PopEffect);
        assert!(list.validate().is_err());
    }
}
