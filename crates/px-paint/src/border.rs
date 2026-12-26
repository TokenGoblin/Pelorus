//! Borders and outlines: the ring between two edges, coloured side by side.
//!
//! # Geometry
//!
//! [`Edges`] is the outer edge and the padding edge on the pixel grid. A pixel of
//! the ring belongs to one side; the corners are split along the line from the
//! outer corner to the inner one. That line does not move when the ring is cut
//! into bands, so every style shares it and mixed styles meet where solid ones do.
//!
//! # Styles
//!
//! CSS Backgrounds 3 section 3.2 says what each style looks like and leaves the
//! rest to the browser. The choices here:
//!
//! - `double`: two lines of a third of the width, the outer remainder in the gap.
//!   Below 3 px there is no room for a gap and it is solid.
//! - `groove` and `ridge`: two halves, lit from the top left like `inset` and
//!   `outset`, which are one. Below 2 px, `inset` and `outset`.
//! - `dashed`: dashes of twice the width (three times below 3 px) with gaps as
//!   near that as makes a whole number of dashes, one at each end.
//! - `dotted`: round dots a width apart, again a whole number, one in each corner;
//!   two sides meeting at a corner share its dot. Below 2 px, square dots.
//!
//! A dash or dot starts on a whole pixel on a straight side, so it is crisp. On a
//! rounded corner the pattern follows the middle of the line, and the two sides
//! meet halfway round it.
//!
//! Everything is integer arithmetic: positions along a side are in 1/64 px.

use crate::display_list::{BorderSide, BorderStyle, Color, RoundedRect};
use crate::gradient::{UNIT, turn};
use crate::raster::{Canvas, Clip, PxRect, plot, snap, snap_rect};
use crate::round::Shape;

/// Position units per pixel.
const FINE: i64 = 64;

/// Sides in the order of `[BorderSide; 4]`.
const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;

/// The outer edge and the padding edge of a border, in pixels.
#[derive(Clone, Copy, Debug)]
struct Edges {
    outer: PxRect,
    inner: PxRect,
}

impl Edges {
    /// Snap a border to pixels. A side with a width covers at least one pixel,
    /// and the inner edge stays inside the outer one.
    fn new(outer: PxRect, rect: [i64; 4], widths: [i64; 4]) -> Edges {
        let [x, y, w, h] = rect;
        let [wt, wr, wb, wl] = widths;
        let mut i = PxRect {
            x0: snap(x + wl),
            x1: snap(x + w - wr),
            y0: snap(y + wt),
            y1: snap(y + h - wb),
        };
        i.x0 = if wl > 0 {
            i.x0.max(outer.x0 + 1)
        } else {
            outer.x0
        };
        i.x1 = if wr > 0 {
            i.x1.min(outer.x1 - 1)
        } else {
            outer.x1
        };
        i.y0 = if wt > 0 {
            i.y0.max(outer.y0 + 1)
        } else {
            outer.y0
        };
        i.y1 = if wb > 0 {
            i.y1.min(outer.y1 - 1)
        } else {
            outer.y1
        };
        i.x0 = i.x0.min(outer.x1);
        i.x1 = i.x1.max(outer.x0);
        i.y0 = i.y0.min(outer.y1);
        i.y1 = i.y1.max(outer.y0);
        // Crossing edges meet at the midpoint.
        if i.x0 > i.x1 {
            let m = (i.x0 + i.x1).div_euclid(2);
            (i.x0, i.x1) = (m, m);
        }
        if i.y0 > i.y1 {
            let m = (i.y0 + i.y1).div_euclid(2);
            (i.y0, i.y1) = (m, m);
        }
        Edges { outer, inner: i }
    }

    /// The four line widths in pixels.
    fn widths(&self) -> [i64; 4] {
        let (o, i) = (self.outer, self.inner);
        [i.y0 - o.y0, o.x1 - i.x1, o.y1 - i.y1, i.x0 - o.x0]
    }

    /// The outer edge moved in by `d` pixels on each side.
    fn inset(&self, d: [i64; 4]) -> PxRect {
        let o = self.outer;
        PxRect {
            x0: o.x0 + d[LEFT],
            y0: o.y0 + d[TOP],
            x1: o.x1 - d[RIGHT],
            y1: o.y1 - d[BOTTOM],
        }
    }

    /// The side pixel `(px, py)` belongs to.
    fn owner(&self, px: i64, py: i64) -> usize {
        let (o, i) = (self.outer, self.inner);
        let (l, r) = (px < i.x0, px >= i.x1);
        let (t, b) = (py < i.y0, py >= i.y1);
        match (l || r, t || b) {
            (true, false) => return if l { LEFT } else { RIGHT },
            (false, true) => return if t { TOP } else { BOTTOM },
            _ => {}
        }
        // Corner square: split along the diagonal (doubled coordinates so pixel
        // centres are integers). A pixel inside the inner box (the cut-away part
        // of a rounded inner corner) belongs to the nearest corner's quadrant.
        let (l, t) = if l || r || t || b {
            (l, t)
        } else {
            (2 * px + 1 < o.x0 + o.x1, 2 * py + 1 < o.y0 + o.y1)
        };
        let (dx, vband) = if l {
            (2 * (px - o.x0) + 1, i.x0 - o.x0)
        } else {
            (2 * (o.x1 - px) - 1, o.x1 - i.x1)
        };
        let (dy, hband) = if t {
            (2 * (py - o.y0) + 1, i.y0 - o.y0)
        } else {
            (2 * (o.y1 - py) - 1, o.y1 - i.y1)
        };
        if dy * vband <= dx * hband {
            if t { TOP } else { BOTTOM }
        } else if l {
            LEFT
        } else {
            RIGHT
        }
    }
}

/// Draw `sides` around `shape`.
pub(crate) fn draw(cv: &mut Canvas, clip: &Clip, shape: &RoundedRect, sides: &[BorderSide; 4]) {
    let r = &shape.rect;
    let outer = snap_rect(r);
    if outer.is_empty() || outer.intersect(clip.rect).is_empty() {
        return;
    }
    let widths = sides.map(|s| match s.style {
        BorderStyle::None => 0,
        _ => i64::from(s.width.0).max(0),
    });
    let rect = [r.x.0, r.y.0, r.width.0, r.height.0].map(i64::from);
    let edges = Edges::new(outer, rect, widths);
    let rounded = Some(Shape::from_item(shape)).filter(Shape::is_rounded);
    let px = edges.widths();
    let style = |i: usize| match (sides[i].style, px[i]) {
        (BorderStyle::Double, w) if w < 3 => BorderStyle::Solid,
        (BorderStyle::Groove, w) if w < 2 => BorderStyle::Inset,
        (BorderStyle::Ridge, w) if w < 2 => BorderStyle::Outset,
        (s, _) => s,
    };
    let styles = [style(0), style(1), style(2), style(3)];
    let lit = |i: usize, sunken: bool| shade(sides[i].color, sunken == matches!(i, TOP | LEFT));

    // The styles that are one line across the whole width.
    let pattern = |i: usize| match styles[i] {
        s @ (BorderStyle::Dashed | BorderStyle::Dotted) => {
            Some(Pattern::new(&edges, rounded.as_ref(), i, s))
        }
        _ => None,
    };
    let patterns = [pattern(0), pattern(1), pattern(2), pattern(3)];
    if styles.iter().any(|s| {
        !matches!(
            s,
            BorderStyle::None | BorderStyle::Double | BorderStyle::Groove | BorderStyle::Ridge
        )
    }) {
        let line = [0, 1, 2, 3].map(|i| match styles[i] {
            BorderStyle::Solid | BorderStyle::Dashed | BorderStyle::Dotted => Some(sides[i].color),
            BorderStyle::Inset => Some(lit(i, true)),
            BorderStyle::Outset => Some(lit(i, false)),
            _ => None,
        });
        ring(
            cv,
            clip,
            &edges,
            rounded.as_ref(),
            ([0; 4], px),
            |i, x, y| {
                let cov = patterns[i].as_ref().map_or(255, |p| p.coverage(x, y));
                line[i].map(|c| (c, cov))
            },
        );
    }
    if styles.contains(&BorderStyle::Double) {
        let third = px.map(|w| (w + 1) / 3);
        let line = [0, 1, 2, 3]
            .map(|i| (styles[i] == BorderStyle::Double).then_some((sides[i].color, 255)));
        let far = [0, 1, 2, 3].map(|i| px[i] - third[i]);
        for band in [([0; 4], third), (far, px)] {
            ring(cv, clip, &edges, rounded.as_ref(), band, |i, _, _| line[i]);
        }
    }
    if styles
        .iter()
        .any(|s| matches!(s, BorderStyle::Groove | BorderStyle::Ridge))
    {
        let half = px.map(|w| w / 2);
        for (outside, band) in [(true, ([0; 4], half)), (false, (half, px))] {
            let line = [0, 1, 2, 3].map(|i| match styles[i] {
                BorderStyle::Groove => Some((lit(i, outside), 255)),
                BorderStyle::Ridge => Some((lit(i, !outside), 255)),
                _ => None,
            });
            ring(cv, clip, &edges, rounded.as_ref(), band, |i, _, _| line[i]);
        }
    }
}

/// Paint the band between two insets of the outer edge, asking `paint` for the
/// colour and coverage of each pixel of each side.
fn ring(
    cv: &mut Canvas,
    clip: &Clip,
    edges: &Edges,
    rounded: Option<&Shape>,
    (from, to): ([i64; 4], [i64; 4]),
    paint: impl Fn(usize, i64, i64) -> Option<(Color, u32)>,
) {
    let outer = edges.inset(from);
    let inner = edges.inset(to);
    let vis = outer.intersect(clip.rect);
    if vis.is_empty() {
        return;
    }
    let mut put = |px: i64, py: i64, cov: u32| {
        if let Some((color, c)) = paint(edges.owner(px, py), px, py)
            && c > 0
        {
            plot(cv, clip, px, py, color, (cov * c + 127) / 255);
        }
    };
    if let Some(shape) = rounded {
        // Every pixel the inner shape fully contains is skipped; the rest take
        // their side's colour at the ring's coverage.
        let Some(shape) = shape.inner(outer.x0, outer.y0, outer.x1, outer.y1) else {
            return;
        };
        let hole = shape
            .inner(inner.x0, inner.y0, inner.x1, inner.y1)
            .map(Shape::curved);
        let shape = shape.curved();
        let whole = shape.small_ring(hole.as_ref());
        for py in vis.y0..vis.y1 {
            let (a, b) = match &hole {
                Some(i) if py >= inner.y0 && py < inner.y1 => i.solid_span(py),
                _ => (vis.x1, vis.x1),
            };
            for px in (vis.x0..a.min(vis.x1)).chain(b.max(vis.x0)..vis.x1) {
                let cov = match &whole {
                    Some(w) => w.at(px - shape.x0, py - shape.y0),
                    None => shape.ring_coverage(hole.as_ref(), px, py),
                };
                if cov > 0 {
                    put(px, py, cov);
                }
            }
        }
        return;
    }
    for py in vis.y0..vis.y1 {
        let (a, b) = if py < inner.y0 || py >= inner.y1 {
            (vis.x1, vis.x1)
        } else {
            (inner.x0, inner.x1)
        };
        for px in (vis.x0..a.min(vis.x1)).chain(b.max(vis.x0)..vis.x1) {
            put(px, py, 255);
        }
    }
}

/// The colour of a side that catches the light, or does not. A colour too dark
/// for its shadow to show is lightened on the lit side instead.
fn shade(c: Color, dark: bool) -> Color {
    let near_black = c.r.max(c.g).max(c.b) < 64;
    let f = |v: u8| match (dark, near_black) {
        (true, false) => (u32::from(v) * 3 / 5) as u8,
        (false, true) => v.saturating_add(84),
        _ => v,
    };
    Color {
        r: f(c.r),
        g: f(c.g),
        b: f(c.b),
        a: c.a,
    }
}

/// One end of a side: a square corner, or the curve the line's middle follows.
#[derive(Clone, Copy, Debug)]
struct End {
    /// The outer corner's radii along and across the side, in 1/64 px; zero for
    /// a square corner.
    along: i64,
    across: i64,
    /// Length of the middle line round the whole corner.
    arc: i64,
}

/// Where the dashes or dots of one side are. Positions run along the side from
/// its first corner: the outer corner itself when that is square, halfway round
/// the curve when it is rounded.
#[derive(Clone, Copy, Debug)]
struct Pattern {
    side: usize,
    outer: PxRect,
    /// Line width.
    width: i64,
    ends: [End; 2],
    /// Length of a mark.
    mark: i64,
    /// Centre of the first mark, and the distance the last one is from it.
    first: i64,
    span: i64,
    /// Gaps between marks; 0 for a side with no room for two, which is solid.
    gaps: i64,
    round: bool,
    /// Marks start on whole pixels.
    crisp: bool,
}

impl Pattern {
    fn new(edges: &Edges, shape: Option<&Shape>, side: usize, style: BorderStyle) -> Pattern {
        let px = edges.widths();
        let width = px[side] * FINE;
        // The corners in order along the side, and the neighbour each is shared with.
        let (corners, beside) = match side {
            TOP => ([0, 1], [LEFT, RIGHT]),
            RIGHT => ([1, 2], [TOP, BOTTOM]),
            BOTTOM => ([3, 2], [LEFT, RIGHT]),
            _ => ([0, 3], [TOP, BOTTOM]),
        };
        let end = |k: usize| {
            let (rx, ry) = shape.map_or((0, 0), |s| s.radii(corners[k], FINE));
            let (along, across) = if matches!(side, TOP | BOTTOM) {
                (rx, ry)
            } else {
                (ry, rx)
            };
            if along == 0 || across == 0 {
                return End {
                    along: 0,
                    across: 0,
                    arc: 0,
                };
            }
            // A quarter of an ellipse: close to pi/2 times the RMS radius.
            let a = (along - px[beside[k]] * FINE / 2).max(0);
            let b = (across - width / 2).max(0);
            let rms = ((a * a + b * b) / 2).isqrt();
            End {
                along,
                across,
                arc: rms * 11 / 7,
            }
        };
        let ends = [end(0), end(1)];
        let o = edges.outer;
        let side_len = if matches!(side, TOP | BOTTOM) {
            o.x1 - o.x0
        } else {
            o.y1 - o.y0
        } * FINE;
        let total = side_len - ends[0].along - ends[1].along + (ends[0].arc + ends[1].arc) / 2;
        let dotted = style == BorderStyle::Dotted;
        let mark = match (dotted, px[side]) {
            (true, _) => width,
            (false, w) if w < 3 => 3 * width,
            (false, _) => 2 * width,
        };
        // A mark sits inside a square corner and astride the middle of a curve.
        let room = |e: End| if e.arc == 0 { mark / 2 } else { 0 };
        let first = room(ends[0]);
        let span = total - first - room(ends[1]);
        let pitch = (2 * mark).max(1);
        Pattern {
            side,
            outer: o,
            width,
            ends,
            mark,
            first,
            span,
            gaps: if span <= mark {
                0
            } else {
                ((span + pitch / 2) / pitch).max(1)
            },
            round: dotted && px[side] >= 2,
            crisp: ends.iter().all(|e| e.arc == 0),
        }
    }

    /// Where pixel `(px, py)`'s centre is: along the side, and across the line
    /// from its outer edge.
    fn position(&self, px: i64, py: i64) -> (i64, i64) {
        let o = self.outer;
        let mid = |v: i64| v * FINE + FINE / 2;
        let (s, len, depth) = match self.side {
            TOP => (px - o.x0, o.x1 - o.x0, py - o.y0),
            RIGHT => (py - o.y0, o.y1 - o.y0, o.x1 - 1 - px),
            BOTTOM => (px - o.x0, o.x1 - o.x0, o.y1 - 1 - py),
            _ => (py - o.y0, o.y1 - o.y0, px - o.x0),
        };
        let (s, len, depth) = (mid(s), len * FINE, mid(depth));
        let [a, b] = self.ends;
        // The start of the straight part, as a position along the pattern.
        let straight = a.arc / 2;
        // How far round a curve a point is, and how deep: `u` outward along the
        // side and `v` outward across it, from the curve's centre.
        let curve = |e: End, u: i64| {
            let v = e.across - depth;
            // On the unit circle, so an elliptical corner turns evenly.
            let unit = |n: i64, d: i64| (n * UNIT / d).clamp(-4 * UNIT, 4 * UNIT);
            let (cu, cv) = (unit(u, e.along), unit(v, e.across));
            let round = turn(cu, -cv).min(UNIT / 2) * 4 * e.arc / UNIT;
            let radius = (cu * cu + cv * cv).isqrt();
            (round, (UNIT - radius) * ((e.along + e.across) / 2) / UNIT)
        };
        if s < a.along {
            let (round, depth) = curve(a, a.along - s);
            (straight - round, depth)
        } else if len - s < b.along {
            let (round, depth) = curve(b, b.along - (len - s));
            (straight + len - a.along - b.along + round, depth)
        } else {
            (straight + s - a.along, depth)
        }
    }

    /// How much of pixel `(px, py)` the marks cover, `0..=255`.
    fn coverage(&self, px: i64, py: i64) -> u32 {
        if self.gaps == 0 {
            return 255;
        }
        let (s, depth) = self.position(px, py);
        let near = ((s - self.first) * self.gaps + self.span / 2).div_euclid(self.span);
        let k = near.clamp(0, self.gaps);
        let mut centre = self.first + k * self.span / self.gaps;
        if self.crisp {
            let start = centre - self.mark / 2;
            centre = (start + FINE / 2).div_euclid(FINE) * FINE + self.mark / 2;
        }
        let along = (s - centre).abs();
        let away = if self.round {
            let across = depth - self.width / 2;
            (along * along + across * across).isqrt()
        } else {
            along
        };
        let cov = (self.mark / 2 - away + FINE / 2).clamp(0, FINE);
        (cov * 255 / FINE) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::{Corner, CornerShape, DisplayList, Item, Rect};
    use px_layout::geom::px;

    const INK: Color = Color {
        r: 200,
        g: 100,
        b: 50,
        a: 255,
    };
    const W: u8 = 255;

    fn side(w: i32, style: BorderStyle) -> BorderSide {
        BorderSide {
            width: px(w),
            style,
            color: INK,
        }
    }

    fn drawn(w: i32, h: i32, r: i32, sides: [BorderSide; 4]) -> Canvas {
        let rect = Rect {
            x: px(0),
            y: px(0),
            width: px(w),
            height: px(h),
        };
        let mut l = DisplayList::new();
        l.push(if r == 0 {
            Item::Border { rect, sides }
        } else {
            let corner = Corner {
                rx: px(r),
                ry: px(r),
                shape: CornerShape::ROUND,
            };
            Item::RoundedBorder {
                shape: RoundedRect::new(rect, [corner; 4]),
                sides,
            }
        });
        crate::raster::rasterize(&l, w as u32, h as u32).unwrap()
    }

    /// A row as text: `#` full ink, `.` paper, `+` between.
    fn row(c: &Canvas, y: u32) -> String {
        (0..c.width)
            .map(|x| match c.pixel(x, y) {
                Some([200, 100, 50, 255]) => '#',
                Some([W, W, W, W]) => '.',
                _ => '+',
            })
            .collect()
    }

    fn column(c: &Canvas, x: u32) -> String {
        (0..c.height)
            .map(|y| match c.pixel(x, y) {
                Some([200, 100, 50, 255]) => '#',
                Some([W, W, W, W]) => '.',
                _ => '+',
            })
            .collect()
    }

    #[test]
    fn double_is_two_lines_with_the_gap_between() {
        for (w, want) in [
            (2, "##......##"),
            (3, "#.#....#.#"),
            (4, "#..#..#..#"),
            (5, "##.####.##"),
        ] {
            let c = drawn(10, 10, 0, [side(w, BorderStyle::Double); 4]);
            assert_eq!(row(&c, 5), want, "width {w}");
            assert_eq!(column(&c, 5), want, "width {w}");
        }
        // The corner: both lines turn, and the gap turns with them.
        let c = drawn(10, 10, 0, [side(3, BorderStyle::Double); 4]);
        assert_eq!(row(&c, 0), "##########");
        assert_eq!(row(&c, 1), "#........#");
        assert_eq!(row(&c, 2), "#.######.#");
        assert_eq!(row(&c, 3), "#.#....#.#");
    }

    #[test]
    fn dashes_fit_the_side_with_one_at_each_end() {
        let none = side(0, BorderStyle::None);
        let top = [side(4, BorderStyle::Dashed), none, none, none];
        let c = drawn(40, 10, 0, top);
        assert_eq!(row(&c, 0), "########........########........########");
        assert_eq!(row(&c, 3), row(&c, 0));
        assert_eq!(row(&c, 4), ".".repeat(40));
        // Not a multiple: the gaps give, never the dashes, and all stay crisp.
        let r = row(&drawn(45, 10, 0, top), 0);
        assert!(
            r.starts_with("########.") && r.ends_with(".########"),
            "{r}"
        );
        assert!(!r.contains('+'), "{r}");
        assert_eq!(r.matches('#').count(), 24, "{r}");
        // A side too short for two dashes is a line.
        assert_eq!(row(&drawn(12, 10, 0, top), 0), "#".repeat(12));
    }

    #[test]
    fn a_one_pixel_dotted_line_is_every_other_pixel() {
        let none = side(0, BorderStyle::None);
        let c = drawn(11, 5, 0, [side(1, BorderStyle::Dotted), none, none, none]);
        assert_eq!(row(&c, 0), "#.#.#.#.#.#");
    }

    #[test]
    fn dots_are_round_and_two_sides_share_the_corner_one() {
        let c = drawn(80, 80, 0, [side(16, BorderStyle::Dotted); 4]);
        // Centre of the corner dot, and the corner itself.
        assert_eq!(c.pixel(8, 8), Some([200, 100, 50, 255]));
        assert_eq!(c.pixel(0, 0), Some([W; 4]));
        // Symmetrical about the diagonal and both middles.
        for y in 0..80 {
            for x in 0..80 {
                let p = c.pixel(x, y);
                assert_eq!(p, c.pixel(y, x), "({x},{y})");
                assert_eq!(p, c.pixel(79 - x, y), "({x},{y})");
                assert_eq!(p, c.pixel(x, 79 - y), "({x},{y})");
            }
        }
    }

    #[test]
    fn a_rounded_pattern_follows_the_curve() {
        for style in [BorderStyle::Dashed, BorderStyle::Dotted] {
            let c = drawn(120, 120, 60, [side(6, style); 4]);
            // Along the middle of the ring, marks and gaps alternate.
            let mut runs = 0;
            let mut last = None;
            for i in 0..720 {
                let a = f64::from(i).to_radians() / 2.0;
                let (x, y) = (60.0 + 57.0 * a.cos(), 60.0 + 57.0 * a.sin());
                let on = c.pixel(x as u32, y as u32).is_some_and(|p| p[2] < 150);
                runs += u32::from(last.is_some_and(|l| l != on));
                last = Some(on);
            }
            // 358 px round; marks of 12 or 6 with gaps to match.
            let marks = runs / 2;
            let want = if style == BorderStyle::Dashed { 15 } else { 30 };
            assert!(marks.abs_diff(want) <= 2, "{style:?}: {marks}");
        }
    }

    #[test]
    fn inset_is_dark_above_and_left_and_groove_is_both() {
        let dark = Some([120, 60, 30, 255]);
        let plain = Some([200, 100, 50, 255]);
        let c = drawn(20, 20, 0, [side(4, BorderStyle::Inset); 4]);
        assert_eq!((c.pixel(10, 1), c.pixel(1, 10)), (dark, dark));
        assert_eq!((c.pixel(10, 18), c.pixel(18, 10)), (plain, plain));
        let c = drawn(20, 20, 0, [side(4, BorderStyle::Groove); 4]);
        assert_eq!((c.pixel(10, 0), c.pixel(10, 3)), (dark, plain));
        assert_eq!((c.pixel(10, 16), c.pixel(10, 19)), (dark, plain));
        let c = drawn(20, 20, 0, [side(4, BorderStyle::Ridge); 4]);
        assert_eq!((c.pixel(10, 0), c.pixel(10, 3)), (plain, dark));
        // Black still shows which side is lit.
        assert_ne!(shade(Color::BLACK, true), shade(Color::BLACK, false));
    }

    #[test]
    fn mixed_styles_meet_on_the_diagonal() {
        let c = drawn(
            20,
            20,
            0,
            [
                side(6, BorderStyle::Solid),
                side(6, BorderStyle::Double),
                side(6, BorderStyle::Solid),
                side(6, BorderStyle::Double),
            ],
        );
        assert_eq!(row(&c, 0), "#".repeat(20));
        assert_eq!(row(&c, 10), "##..##........##..##");
        // The gap starts at the diagonal, under the solid side.
        assert_eq!(row(&c, 4).chars().take(6).collect::<String>(), "##..##");
        assert_eq!(row(&c, 2).chars().take(6).collect::<String>(), "######");
    }

    #[test]
    fn extreme_sizes_are_bounded() {
        for style in [
            BorderStyle::Dotted,
            BorderStyle::Dashed,
            BorderStyle::Double,
            BorderStyle::Groove,
        ] {
            for r in [0, 1, i32::MAX / 60] {
                let big = px(i32::MAX / 120);
                let rect = Rect {
                    x: px(-1000),
                    y: px(-1000),
                    width: big,
                    height: big,
                };
                let corner = Corner {
                    rx: px(r),
                    ry: px(r),
                    shape: CornerShape::ROUND,
                };
                for w in [0, 1, 1001, i32::MAX / 60] {
                    let mut l = DisplayList::new();
                    l.push(Item::RoundedBorder {
                        shape: RoundedRect::new(rect, [corner; 4]),
                        sides: [side(w, style); 4],
                    });
                    crate::raster::rasterize(&l, 8, 8).unwrap();
                }
            }
        }
    }
}
