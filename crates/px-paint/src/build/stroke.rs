//! The line around letters (`-webkit-text-stroke`): outlined headlines.

use px_image::svg::vector::{Cap, Join, Mat, Q, Seg, StrokeStyle, p};
use px_layout::geom::Au;
use px_layout::text::font_of;
use px_text::glyf::PathCmd;
use std::sync::Arc;

use crate::board::{Board, How, Ink, Op, Pen, Shape};
use crate::display_list::{DisplayList, ImageData, ImageFilter, Item, PositionedGlyph, Rect};

/// `v` as px.
fn px(v: i64) -> Q {
    Q::ratio(v, 60)
}

/// Draw a line this wide around the glyphs, on top of them. What is too large to be drawn is
/// left out.
pub(super) fn around(
    list: &mut DisplayList,
    font: px_text::FontId,
    size: Au,
    glyphs: &[PositionedGlyph],
    wide: Au,
    color: [u8; 4],
) {
    let Some(font) = font_of(font).filter(|_| color[3] > 0 && size.0 > 0) else {
        return;
    };
    let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) else {
        return;
    };
    // Letters go beyond their own room by a part of their size at most.
    let room = i64::from(size.0) + i64::from(wide.0);
    let all = glyphs.iter().map(|g| i64::from(g.y.0));
    let (low, high) = (all.clone().min(), all.max());
    let ends = [first, last].map(|g| i64::from(g.x.0));
    let left = (ends[0].min(ends[1]) - room).div_euclid(60);
    let right = (ends[0].max(ends[1]) + 2 * room).div_euclid(60);
    let top = (low.unwrap_or(0) - 2 * room).div_euclid(60);
    let bottom = (high.unwrap_or(0) + room).div_euclid(60);
    let (Ok(w), Ok(h)) = (u32::try_from(right - left), u32::try_from(bottom - top)) else {
        return;
    };
    let Some(mut board) = Board::new(w, h) else {
        return;
    };
    let units = i64::from(font.units_per_em().max(1)) * 60;
    let mut path = Vec::new();
    for g in glyphs {
        let Some(outline) = u16::try_from(g.glyph_id)
            .ok()
            .and_then(|id| font.outline(id).ok())
        else {
            continue;
        };
        let (x, y) = (
            px(i64::from(g.x.0) - left * 60),
            px(i64::from(g.y.0) - top * 60),
        );
        let to = |at: px_text::glyf::Pt| {
            let by = |v: i32| Q::ratio(i64::from(v) * i64::from(size.0), units);
            p(x + by(at.x), y - by(at.y))
        };
        let mut now = p(x, y);
        for c in &outline.commands {
            path.push(match *c {
                PathCmd::MoveTo(a) => {
                    now = to(a);
                    Seg::M(now)
                }
                PathCmd::LineTo(a) => {
                    now = to(a);
                    Seg::L(now)
                }
                PathCmd::QuadTo(m, a) => {
                    let (m, end) = (to(m), to(a));
                    let near = |a: px_image::svg::vector::P| {
                        p(a.x + (m.x - a.x).scale(2, 3), a.y + (m.y - a.y).scale(2, 3))
                    };
                    let step = Seg::C(near(now), near(end), end);
                    now = end;
                    step
                }
                PathCmd::Close => Seg::Z,
            });
        }
    }
    let pen = Pen {
        style: StrokeStyle {
            width: px(i64::from(wide.0)),
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: Q::int(4),
        },
        dashes: Vec::new(),
        offset: Q::ZERO,
    };
    let shape = Shape {
        path: &path,
        matrix: Mat::scaling(Q::ONE, Q::ONE),
        even_odd: false,
        pen: Some(&pen),
    };
    let how = How {
        alpha: 255,
        op: Op::default(),
        clip: None,
        shadow: None,
    };
    board.draw(&shape, &Ink::Flat(color), &how);
    let picture: Arc<ImageData> = Arc::new(board.picture());
    if let Some(image) = list.add_image(&picture) {
        let au = |v: i64| Au(i32::try_from(v * 60).unwrap_or(0));
        list.push(Item::Image {
            rect: Rect {
                x: au(left),
                y: au(top),
                width: au(right - left),
                height: au(bottom - top),
            },
            image,
            filter: ImageFilter::Nearest,
        });
    }
}
