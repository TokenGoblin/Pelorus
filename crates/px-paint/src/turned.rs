//! Drawing what is in a turned box ([`Item::PushTurn`]).
//!
//! A box that is only larger or smaller is drawn with everything in it that much larger or
//! smaller, so letters are as sharp as at any size. For any other turn what is in it is
//! drawn as it is, on nothing, as large as it is going to be, and each pixel of the canvas
//! then takes the colour of where it comes from: from the four pixels around that point, by
//! how near they are. A flip and a quarter turn of a box that starts and ends on whole
//! pixels take each pixel from one.
//!
//! All in integers: places in the picture are in 1/65536 px.

use px_layout::geom::Au;
use px_layout::turn::{ONE, Turn};

use crate::display_list::{
    BorderSide, DisplayList, GradientFill, GradientGeometry, Item, Rect, RoundedRect,
};
use crate::raster::{Canvas, Clip, Drawing, PxRect, RasterError, extent};

/// Most pixels of one such picture.
const MOST: i64 = 1 << 23;

/// How deep they may be in each other. Each is drawn twice, so one more doubles the work.
pub(crate) const DEEPEST: usize = 4;

type P = (Au, Au);

/// `part` of a list with everything `times` larger, counted from `from`, which is put at
/// `to`.
pub(crate) fn resized(
    list: &DisplayList,
    part: std::ops::Range<usize>,
    times: i32,
    from: P,
    to: P,
) -> DisplayList {
    let long = |v: Au| {
        let v = (i64::from(v.0) * i64::from(times) + i64::from(ONE / 2)) >> 16;
        Au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
    };
    let place =
        |v: Au, from: Au, to: Au| Au(long(Au(v.0.saturating_sub(from.0))).0.saturating_add(to.0));
    let rect = |r: Rect| {
        let (x, y) = (place(r.x, from.0, to.0), place(r.y, from.1, to.1));
        let right = Au(r.x.0.saturating_add(r.width.0));
        let bottom = Au(r.y.0.saturating_add(r.height.0));
        Rect {
            x,
            y,
            width: Au(place(right, from.0, to.0).0.saturating_sub(x.0)),
            height: Au(place(bottom, from.1, to.1).0.saturating_sub(y.0)),
        }
    };
    let shape = |s: RoundedRect| {
        let corners = s.corners.map(|mut c| {
            c.rx = long(c.rx);
            c.ry = long(c.ry);
            c
        });
        RoundedRect::new(rect(s.rect), corners)
    };
    let sides = |s: [BorderSide; 4]| {
        s.map(|mut b| {
            b.width = long(b.width);
            b
        })
    };
    let effects = |out: &mut DisplayList, effect: u32| {
        let index = u32::try_from(out.effects.len()).unwrap_or(u32::MAX);
        if let Some(own) = list.effects.get(effect as usize) {
            out.effects.push(if times == ONE {
                std::sync::Arc::clone(own)
            } else {
                // The picture of a mask is from the point it is put at.
                let none = (Au(0), Au(0));
                let whole = |l: &DisplayList| resized(l, 0..l.items.len(), times, none, none);
                std::sync::Arc::new(own.resized(long, whole))
            });
        }
        index
    };
    let mut out = DisplayList::new();
    for item in list.items.get(part).unwrap_or_default() {
        let mut item = *item;
        match &mut item {
            Item::FillRect { rect: r, .. }
            | Item::TextRun { rect: r, .. }
            | Item::PushClip { rect: r } => *r = rect(*r),
            Item::Border { rect: r, sides: s } => {
                *r = rect(*r);
                *s = sides(*s);
            }
            Item::RoundedBorder { shape: r, sides: s } => {
                *r = shape(*r);
                *s = sides(*s);
            }
            Item::FillRoundedRect { shape: r, .. } | Item::PushRoundedClip { shape: r } => {
                *r = shape(*r);
            }
            Item::Behind { shape: r, effect } => {
                *r = shape(*r);
                *effect = effects(&mut out, *effect);
            }
            Item::PushEffect { effect, at } => {
                *at = (place(at.0, from.0, to.0), place(at.1, from.1, to.1));
                *effect = effects(&mut out, *effect);
            }
            Item::Shadow {
                shape: s,
                edge,
                blur,
                ..
            } => {
                *s = shape(*s);
                *edge = shape(*edge);
                *blur = long(*blur);
            }
            Item::Image { rect: r, image, .. } => {
                *r = rect(*r);
                let Some(own) = list.images.get(*image as usize) else {
                    continue;
                };
                let known = out
                    .images
                    .iter()
                    .rposition(|i| std::sync::Arc::ptr_eq(i, own));
                let at = known.unwrap_or(out.images.len());
                if known.is_none() {
                    out.images.push(std::sync::Arc::clone(own));
                }
                *image = u32::try_from(at).unwrap_or(u32::MAX);
            }
            Item::Gradient { rect: r, gradient } => {
                *r = rect(*r);
                let Some(own) = list.gradients.get(*gradient as usize) else {
                    continue;
                };
                *gradient = u32::try_from(out.gradients.len()).unwrap_or(u32::MAX);
                out.gradients.push(if times == ONE {
                    std::sync::Arc::clone(own)
                } else {
                    std::sync::Arc::new(resized_fill(own, long))
                });
            }
            Item::GlyphRun {
                size, start, len, ..
            } => {
                *size = long(*size);
                let own = list.run_glyphs(*start, *len).unwrap_or_default();
                *start = u32::try_from(out.glyphs.len()).unwrap_or(u32::MAX);
                out.glyphs.extend(own.iter().map(|g| {
                    let mut g = *g;
                    g.x = place(g.x, from.0, to.0);
                    g.y = place(g.y, from.1, to.1);
                    g
                }));
            }
            Item::PushTurn { turn } => {
                turn.at = (
                    place(turn.at.0, from.0, to.0),
                    place(turn.at.1, from.1, to.1),
                );
                turn.to = (long(turn.to.0), long(turn.to.1));
                turn.far = turn.far.map(|v| {
                    let v = (i64::from(v) << 16) / i64::from(times.max(1));
                    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
                });
            }
            Item::PopClip
            | Item::PushOpacity { .. }
            | Item::PopOpacity
            | Item::PopTurn
            | Item::PopEffect => {}
        }
        out.push(item);
    }
    out
}

fn resized_fill(fill: &GradientFill, long: impl Fn(Au) -> Au) -> GradientFill {
    let l = |v: i32| long(Au(v)).0;
    GradientFill {
        geometry: match fill.geometry {
            GradientGeometry::Linear { x0, y0, x1, y1 } => GradientGeometry::Linear {
                x0: l(x0),
                y0: l(y0),
                x1: l(x1),
                y1: l(y1),
            },
            GradientGeometry::Radial { cx, cy, rx, ry } => GradientGeometry::Radial {
                cx: l(cx),
                cy: l(cy),
                rx: l(rx).max(1),
                ry: l(ry).max(1),
            },
            GradientGeometry::Conic { cx, cy, from } => GradientGeometry::Conic {
                cx: l(cx),
                cy: l(cy),
                from,
            },
        },
        stops: fill.stops.clone(),
        repeating: fill.repeating,
    }
}

/// The pixels around `r` once it is turned.
pub(crate) fn around(turn: &Turn, r: PxRect) -> PxRect {
    if r.is_empty() {
        return r;
    }
    let au = |v: i64| {
        Au(i32::try_from(v.saturating_mul(60)).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
    };
    let [left, top, right, bottom] = turn.around([au(r.x0), au(r.y0), au(r.x1), au(r.y1)]);
    PxRect {
        x0: i64::from(left.0).div_euclid(60),
        y0: i64::from(top.0).div_euclid(60),
        x1: (i64::from(right.0) + 59).div_euclid(60),
        y1: (i64::from(bottom.0) + 59).div_euclid(60),
    }
}

/// How much larger what is in the box is drawn than it is: as large as the longer of the
/// places that a width and a height of one go to, so that nothing is made larger later.
fn detail(turn: &Turn) -> i32 {
    let [a, b, c, d] = turn.m.map(|v| i128::from(v) * i128::from(v));
    let longest = (a + b).max(c + d).max(0).unsigned_abs().isqrt();
    let longest = i32::try_from(longest).unwrap_or(i32::MAX);
    // Within rounding of one it is one: whole pixels stay whole.
    if (longest - ONE).abs() < ONE / 512 {
        return ONE;
    }
    longest.clamp(ONE / 16, 8 * ONE)
}

/// Draw the items of `part` of `list` as `turn` says, through `clip`.
pub(crate) fn draw(
    cv: &mut Canvas,
    clip: &Clip,
    list: &DisplayList,
    part: std::ops::Range<usize>,
    turn: &Turn,
    on: &mut Drawing<'_>,
) -> Result<(), RasterError> {
    if turn.determinant() == 0 || clip.rect.is_empty() {
        return Ok(());
    }
    if let Some(times) = turn.scale() {
        let own = resized(list, part, times, turn.at, turn.there());
        return on.draw(cv, &own, clip.clone());
    }
    if on.depth >= DEEPEST {
        return Ok(());
    }
    if !turn.is_flat() {
        return draw_far(cv, clip, list, part, turn, on);
    }
    // Where the point that stays is in a pixel is where it stays in the picture's.
    let there = turn.there();
    let times = detail(turn);
    let phase = |v: Au| Au(v.0.rem_euclid(60));
    let to = (phase(there.0), phase(there.1));
    let mut own = resized(list, part, times, turn.at, to);
    // The part of it that ends up where something can be seen.
    let back = |v: Au, at: Au, to: Au| {
        let v = ((i64::from(v.0) - i64::from(at.0)) * i64::from(times)) >> 16;
        v + i64::from(to.0)
    };
    let au = |v: i64| Au(i32::try_from(v * 60).unwrap_or(i32::MAX));
    let c = clip.rect;
    let mut seen = PxRect {
        x0: i64::MAX,
        y0: i64::MAX,
        x1: i64::MIN,
        y1: i64::MIN,
    };
    for corner in [(c.x0, c.y0), (c.x1, c.y0), (c.x1, c.y1), (c.x0, c.y1)] {
        let Some(p) = turn.undo((au(corner.0), au(corner.1))) else {
            return Ok(());
        };
        let (x, y) = (
            back(p.0, turn.at.0, to.0).div_euclid(60),
            back(p.1, turn.at.1, to.1).div_euclid(60),
        );
        seen = PxRect {
            x0: seen.x0.min(x - 2),
            y0: seen.y0.min(y - 2),
            x1: seen.x1.max(x + 3),
            y1: seen.y1.max(y + 3),
        };
    }
    let all = extent(&own).intersect(seen);
    if all.is_empty() {
        return Ok(());
    }
    let (w, h) = (all.x1 - all.x0, all.y1 - all.y0);
    if w.saturating_mul(h) > MOST {
        return Ok(());
    }
    let (Ok(wide), Ok(high)) = (u32::try_from(w), u32::try_from(h)) else {
        return Ok(());
    };
    own.shift_all((au(-all.x0), au(-all.y0)));
    let layer = crate::frame::on_nothing((wide, high), |cv| {
        let whole = Clip::of(cv);
        on.depth += 1;
        let done = on.draw(cv, &own, whole);
        on.depth -= 1;
        done
    })?;
    let from = (
        i64::from(to.0.0) - all.x0 * 60,
        i64::from(to.1.0) - all.y0 * 60,
    );
    // Where in the picture a step on the canvas goes.
    let det = i128::from(turn.determinant());
    let step = |v: i64| {
        let v = ((i128::from(v) * i128::from(times)) << 16) / det;
        i64::try_from(v).unwrap_or(0)
    };
    let [a, b, c, d] = turn.m.map(i64::from);
    let (xx, xy, yx, yy) = (step(d), step(-c), step(-b), step(a));
    let to_px = |au: i64| (au << 16) / 60;
    // What the corners of the picture are around on the canvas.
    let shown = {
        let fits = |v: i64| Au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }));
        let own = |px: i64, from: i64, at: Au| {
            fits((((px * 60 - from) << 16) / i64::from(times)) + i64::from(at.0))
        };
        let [left, top, right, bottom] = turn.around([
            own(0, from.0, turn.at.0),
            own(0, from.1, turn.at.1),
            own(w, from.0, turn.at.0),
            own(h, from.1, turn.at.1),
        ]);
        PxRect {
            x0: i64::from(left.0).div_euclid(60) - 1,
            y0: i64::from(top.0).div_euclid(60) - 1,
            x1: i64::from(right.0).div_euclid(60) + 2,
            y1: i64::from(bottom.0).div_euclid(60) + 2,
        }
        .intersect(clip.rect)
    };
    for y in shown.y0..shown.y1 {
        let dy = to_px(y * 60 + 30 - i64::from(there.1.0));
        let dx = to_px(shown.x0 * 60 + 30 - i64::from(there.0.0));
        let start = |p: i64, q: i64, from: i64| {
            let v = (i128::from(p) * i128::from(dx) + i128::from(q) * i128::from(dy)) >> 16;
            // The middle of a pixel is where its colour is.
            i64::try_from(v).unwrap_or(0) + to_px(from) - i64::from(ONE / 2)
        };
        let (mut u, mut v) = (start(xx, xy, from.0), start(yx, yy, from.1));
        for x in shown.x0..shown.x1 {
            // Rounded, as a step is not exact: a pixel that comes from one does.
            let px = layer.near(u + 128, v + 128);
            if px[3] > 0 {
                crate::raster::plot_layer(cv, clip, x, y, px);
            }
            u += xx;
            v += yx;
        }
    }
    Ok(())
}

/// The same for one that goes away from the reader: how much larger or smaller it is differs
/// from place to place.
fn draw_far(
    cv: &mut Canvas,
    clip: &Clip,
    list: &DisplayList,
    part: std::ops::Range<usize>,
    turn: &Turn,
    on: &mut Drawing<'_>,
) -> Result<(), RasterError> {
    let own = resized(list, part, ONE, turn.at, turn.at);
    let c = clip.rect;
    let au = |v: i64| {
        let v = v.saturating_mul(60);
        Au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
    };
    let out = |[l, t, r, b]: [Au; 4], more: i64| PxRect {
        x0: i64::from(l.0).div_euclid(60) - more,
        y0: i64::from(t.0).div_euclid(60) - more,
        x1: i64::from(r.0).div_euclid(60) + 1 + more,
        y1: i64::from(b.0).div_euclid(60) + 1 + more,
    };
    // The part of it that ends up where something can be seen.
    let seen = turn.around_back([au(c.x0), au(c.y0), au(c.x1), au(c.y1)]);
    let all = extent(&own).intersect(out(seen, 2));
    let shown = around(turn, all).intersect(c);
    if all.is_empty() || shown.is_empty() {
        return Ok(());
    }
    // As large as the largest of it is going to be, within what there is room for.
    let mut times = detail(turn);
    let corners = [
        (all.x0, all.y0),
        (all.x1, all.y0),
        (all.x0, all.y1),
        (all.x1, all.y1),
    ];
    let nearest = corners.map(|(x, y)| turn.nearer((au(x), au(y))));
    let nearest = nearest
        .into_iter()
        .max()
        .unwrap_or(ONE)
        .clamp(ONE / 16, 4 * ONE);
    times = i32::try_from((i64::from(times) * i64::from(nearest)) >> 16)
        .unwrap_or(ONE)
        .clamp(ONE / 16, 8 * ONE);
    let fits = |times: i32| {
        let long = |v: i64| (v * i64::from(times)) >> 16;
        long(all.x1 - all.x0).saturating_mul(long(all.y1 - all.y0)) <= MOST
    };
    while times > ONE / 16 && !fits(times) {
        times /= 2;
    }
    let long = |v: i64| (v * i64::from(times) + i64::from(ONE - 1)) >> 16;
    let (w, h) = (long(all.x1 - all.x0) + 1, long(all.y1 - all.y0) + 1);
    if w.saturating_mul(h) > MOST {
        return Ok(());
    }
    let (Ok(wide), Ok(high)) = (u32::try_from(w), u32::try_from(h)) else {
        return Ok(());
    };
    let corner = (au(all.x0), au(all.y0));
    let own = resized(&own, 0..own.items.len(), times, corner, (Au(0), Au(0)));
    let layer = crate::frame::on_nothing((wide, high), |cv| {
        let whole = Clip::of(cv);
        on.depth += 1;
        let done = on.draw(cv, &own, whole);
        on.depth -= 1;
        done
    })?;
    // From `at` to the corner of the picture, and its pixels for each Au.
    let from = (
        i128::from(turn.at.0.0) - i128::from(corner.0.0),
        i128::from(turn.at.1.0) - i128::from(corner.1.0),
    );
    let times = i128::from(times);
    // Where a pixel is in the picture, in 1/65536 px, each still to be divided by the third.
    let place = |x: i64, y: i64| {
        let middle = |v: i64| Au(i32::try_from(v * 60 + 30).unwrap_or(i32::MAX));
        // Fewer of their digits, so that the largest there are can be multiplied.
        let (u, v, w) = turn.back((middle(x), middle(y)));
        let (u, v, w) = (u >> 12, v >> 12, w >> 12);
        let to = |v: i128, from: i128| (v + from * w) * times / 60;
        (to(u, from.0), to(v, from.1), w)
    };
    let sign = if turn.determinant() < 0 { -1 } else { 1 };
    for y in shown.y0..shown.y1 {
        let first = place(shown.x0, y);
        let next = place(shown.x0 + 1, y);
        let step = (next.0 - first.0, next.1 - first.1, next.2 - first.2);
        let (mut u, mut v, mut w) = first;
        for x in shown.x0..shown.x1 {
            if w * sign > 0 {
                // The middle of a pixel is where its colour is.
                let to = |of: i128| (of / w).clamp(-(1 << 30), 1 << 30) as i64;
                let half = i64::from(ONE / 2) - 128;
                let px = layer.near(to(u) - half, to(v) - half);
                if px[3] > 0 {
                    crate::raster::plot_layer(cv, clip, x, y, px);
                }
            }
            u += step.0;
            v += step.1;
            w += step.2;
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::display_list::Color;
    use crate::raster::rasterize;
    use px_layout::geom::px;

    const RED: Color = Color {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const BLUE: Color = Color {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };

    fn fill(x: i32, y: i32, w: i32, h: i32, color: Color) -> Item {
        let rect = Rect {
            x: px(x),
            y: px(y),
            width: px(w),
            height: px(h),
        };
        Item::FillRect { rect, color }
    }

    fn turn(m: [i32; 4], x: i32, y: i32) -> Item {
        let at = (px(x), px(y));
        Item::PushTurn {
            turn: Turn::flat(m, at),
        }
    }

    /// `r` where it is red, `b` where it is blue, `.` where it is white and `?` elsewhere.
    fn seen(items: &[Item]) -> Vec<String> {
        let list = DisplayList {
            items: items.to_vec(),
            ..DisplayList::new()
        };
        let cv = rasterize(&list, 8, 6).unwrap();
        let of = |x, y| match cv.pixel(x, y).unwrap() {
            [255, 0, 0, _] => 'r',
            [0, 0, 255, _] => 'b',
            [255, 255, 255, _] => '.',
            _ => '?',
        };
        (0..6).map(|y| (0..8).map(|x| of(x, y)).collect()).collect()
    }

    #[test]
    fn flips_and_quarter_turns_take_each_pixel_from_one() {
        let flag = [fill(1, 1, 4, 2, RED), fill(1, 1, 1, 1, BLUE)];
        let draw = |m, x, y| {
            let mut all = vec![turn(m, x, y)];
            all.extend(flag);
            all.push(Item::PopTurn);
            seen(&all)
        };
        let flipped = draw([-ONE, 0, 0, ONE], 3, 2);
        assert_eq!(flipped[1], ".rrrb...");
        assert_eq!(flipped[2], ".rrrr...");
        assert_eq!(flipped[3], "........");
        let quarter = draw([0, ONE, -ONE, 0], 3, 2);
        let want = [
            "..rb....", "..rr....", "..rr....", "..rr....", "........", "........",
        ];
        assert_eq!(quarter, want);
        let twice = draw([2 * ONE, 0, 0, 2 * ONE], 1, 1);
        assert_eq!(twice[1], ".bbrrrrr");
        assert_eq!(twice[4], ".rrrrrrr");
        assert_eq!(twice[5], "........");
        assert_eq!(draw([0, 0, 0, ONE], 1, 1), vec!["........"; 6]);
    }

    #[test]
    fn what_clips_a_turned_box_is_not_turned() {
        let clip = |x, y, w, h| Item::PushClip {
            rect: match fill(x, y, w, h, RED) {
                Item::FillRect { rect, .. } => rect,
                _ => unreachable!(),
            },
        };
        let all = [
            clip(0, 0, 3, 6),
            turn([-ONE, 0, 0, ONE], 3, 2),
            clip(2, 0, 3, 2),
            fill(1, 1, 4, 2, RED),
            Item::PopClip,
            Item::PopTurn,
            fill(0, 5, 8, 1, BLUE),
            Item::PopClip,
        ];
        let got = seen(&all);
        assert_eq!(got[1], ".rr.....");
        assert_eq!(got[2], "........");
        assert_eq!(got[5], "bbb.....");
    }

    #[test]
    fn turns_in_each_other_end() {
        let small = [46_341, 46_341, -46_341, 46_341];
        let mut all = Vec::new();
        for _ in 0..40 {
            all.push(turn(small, 3, 3));
        }
        all.push(fill(0, 0, 8, 6, RED));
        all.extend([Item::PopTurn; 40]);
        assert_eq!(seen(&all), vec!["........"; 6]);
        // Within reason they are drawn, and half of what is seen through stays so.
        let mut half = vec![Item::PushOpacity { alpha: 128 }, turn(small, 4, 3)];
        half.extend([turn(small, 4, 3), fill(2, 1, 4, 4, RED), Item::PopTurn]);
        half.extend([Item::PopTurn, Item::PopOpacity]);
        let list = DisplayList {
            items: half,
            ..DisplayList::new()
        };
        let cv = rasterize(&list, 8, 6).unwrap();
        let [r, g, b, _] = cv.pixel(4, 3).unwrap();
        assert!(r == 255 && (126..=128).contains(&g) && g == b, "{g} {b}");
        assert_eq!(cv.pixel(0, 0).unwrap(), [255; 4]);
    }

    #[test]
    fn hostile_numbers_draw_nothing_and_do_not_fail() {
        for m in [
            [i32::MAX, i32::MIN, i32::MIN, i32::MAX],
            [1, 0, 0, 1],
            [i32::MAX, 0, 0, i32::MAX],
            [1, 1, -1, 1],
            [ONE, i32::MAX, 0, ONE],
        ] {
            for at in [(0, 0), (i32::MAX / 60, i32::MIN / 60)] {
                let all = [
                    turn(m, at.0, at.1),
                    fill(-100, -100, i32::MAX / 60, 20_000, RED),
                    Item::PopTurn,
                ];
                let _ = seen(&all);
            }
        }
    }
}
