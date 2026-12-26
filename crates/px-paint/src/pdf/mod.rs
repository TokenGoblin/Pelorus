//! A page on sheets of paper, as a PDF file (ISO 32000-1).
//!
//! What is drawn is the display list, and each sheet has the part of it that is said to be
//! on it. Text is text, so it can be searched and copied, and is as sharp as the printer;
//! boxes, borders of one solid line, clips, turned boxes and opacity are drawn as what they
//! are. The rest (gradients, shadows, filters, the other borders) is drawn by the rasterizer
//! and put there as a picture with the pixels of the list, so whoever wants it sharp lays the
//! page out larger and says so ([`Form::zoom`]).
//!
//! The same list makes the same bytes, and nothing in them says who made the file, when, with
//! what or where: what a page has printed is given to others.

use std::collections::BTreeSet;

use px_layout::geom::Au;
use px_layout::turn::Turn;

use crate::display_list::{
    BorderSide, BorderStyle, Color, Corner, CornerShape, DisplayList, Item, Rect, RoundedRect,
};
use crate::raster::{GlyphSource, PxRect, group_bounds, item_extent};

mod file;
mod letters;
mod pictures;

use file::{File, part, text};
use letters::Letters;
use pictures::Pictures;

/// Most pixels of what is drawn as one picture.
const MOST_PIXELS: i64 = 1 << 24;
/// How deep clips and groups may be in each other. Readers give up at some depth too.
const DEEPEST: usize = 256;

/// What the sheets are like. Lengths are those of a page that is shown in its own size.
#[derive(Clone, Copy, Debug)]
pub struct Form {
    pub size: (Au, Au),
    /// Top, right, bottom, left.
    pub margins: [Au; 4],
    /// How much larger the list is, in percent.
    pub zoom: u32,
}

impl Form {
    /// The part of a sheet that the page is on, in the lengths of the list.
    #[must_use]
    pub fn room(&self) -> (Au, Au) {
        let [t, r, b, l] = self.margins.map(|m| i64::from(m.0.max(0)));
        let long = |v: i64| {
            let v = v.max(60) * i64::from(self.zoom.max(1)) / 100;
            Au(i32::try_from(v).unwrap_or(i32::MAX / 4))
        };
        let (w, h) = (i64::from(self.size.0.0), i64::from(self.size.1.0));
        (long(w - l - r), long(h - t - b))
    }
}

/// Somewhere that something on the page leads.
#[derive(Clone, Debug)]
pub struct Link {
    pub rect: Rect,
    /// The whole address.
    pub to: String,
}

/// Write the file: `parts` of `list` along the block axis, each on a sheet. `None` when it
/// would be longer than `most` bytes, or the list is not one that can be drawn.
#[must_use]
pub fn write(
    title: &str,
    form: &Form,
    list: &DisplayList,
    (parts, links): (&[(Au, Au)], &[Link]),
    source: &dyn GlyphSource,
    most: usize,
) -> Option<Vec<u8>> {
    if !list.clips_balanced() || list.validate().is_err() {
        return None;
    }
    let mut file = File::new();
    let (root, tree, all) = (file.reserve(), file.reserve(), file.reserve());
    let mut to = Drawing {
        list,
        source,
        bounds: group_bounds(list, false),
        letters: Letters::default(),
        pictures: Pictures::default(),
        groups: Vec::new(),
        alphas: BTreeSet::new(),
        all,
        file: &mut file,
    };
    let (wide, high) = (form.size.0.0.max(60), form.size.1.0.max(60));
    let [top, _, _, left] = form.margins.map(|m| i64::from(m.0.max(0)));
    // A point is 1/72 of an inch, and 96 px are one.
    let points = |v: i64| part(v * 3, 240);
    let zoom = i64::from(form.zoom.max(1));
    // A length of the list is 100 of these, and one of the sheet `zoom`.
    let by = zoom * 80;
    let room = form.room();
    let mut sheets = Vec::new();
    for (from, until) in parts {
        let (from, until) = (i64::from(from.0), i64::from(until.0));
        let seen = PxRect {
            x0: 0,
            y0: from.div_euclid(60),
            x1: (i64::from(room.0.0) + 59).div_euclid(60),
            y1: (until + 59).div_euclid(60),
        };
        let drawn = to.sheet(seen)?;
        // Up from the bottom of the sheet to where the page is at `y`.
        let up = |y: i64| part((i64::from(high) - top) * zoom + (from - y) * 100, by);
        let ops = format!(
            "q {one} 0 0 -{one} {x} {y} cm\n0 {from} {w} {h} re W n\n{drawn}Q\n",
            one = part(100, by),
            x = points(left),
            y = up(0),
            w = room.0.0,
            h = until - from,
        );
        let content = to.file.stream("", ops.as_bytes());
        let mut notes = String::new();
        for link in links {
            let r = link.rect;
            let (a, b) = (i64::from(r.y.0), i64::from(r.y.0) + i64::from(r.height.0));
            let (a, b) = (a.max(from), b.min(until));
            let Some(address) = address(&link.to).filter(|_| a < b && r.width.0 > 0) else {
                continue;
            };
            let across = |x: i64| part(x * 100 + left * zoom, by);
            let x = i64::from(r.x.0);
            let number = to.file.add(&format!(
                "<< /Type /Annot /Subtype /Link /Border [0 0 0] /Rect [{} {} {} {}] \
                 /A << /S /URI /URI ({address}) >> >>",
                across(x),
                up(b),
                across(x + i64::from(r.width.0)),
                up(a),
            ));
            notes.push_str(&format!("{number} 0 R "));
        }
        let notes = if notes.is_empty() {
            notes
        } else {
            format!(" /Annots [{notes}]")
        };
        sheets.push(to.file.add(&format!(
            "<< /Type /Page /Parent {tree} 0 R /MediaBox [0 0 {} {}] /Contents {content} 0 R \
             /Resources {all} 0 R{notes} >>",
            points(wide.into()),
            points(high.into()),
        )));
        if to.file.len() > most {
            return None;
        }
    }
    let Drawing {
        letters,
        pictures,
        groups,
        alphas,
        ..
    } = to;
    let named = |letter: char, all: &[usize]| -> String {
        let one = |n: &usize| format!("/{letter}{n} {n} 0 R ");
        all.iter().map(one).collect()
    };
    let states: String = alphas
        .iter()
        .map(|a| format!("/A{a} << /ca {} >> ", part((*a).into(), 255)))
        .collect();
    let resources = format!(
        "<< /Font << {}>> /XObject << {}{}>> /ExtGState << {states}>> >>",
        named('F', &letters.numbers),
        named('I', &pictures.numbers),
        named('G', &groups),
    );
    letters.write(&mut file, source);
    file.put(all, &resources);
    let kids: String = sheets.iter().map(|n| format!("{n} 0 R ")).collect();
    let count = sheets.len();
    file.put(
        tree,
        &format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>"),
    );
    file.put(root, &format!("<< /Type /Catalog /Pages {tree} 0 R >>"));
    let info = file.add(&format!("<< /Title {} >>", text(title)));
    let out = file.end(root, info);
    (out.len() <= most).then_some(out)
}

/// An address as a file has it, if it is one that somebody else can go to.
fn address(to: &str) -> Option<String> {
    let known = ["https://", "http://", "mailto:", "tel:"];
    let is = |k: &&str| to.get(..k.len()).is_some_and(|t| t.eq_ignore_ascii_case(k));
    let plain = to.bytes().all(|b| b.is_ascii_graphic());
    (plain && to.len() <= 2048 && known.iter().any(is)).then(|| {
        to.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    })
}

/// A clip or a turned box, which is only said once there is something in it.
struct Open {
    how: String,
    said: bool,
}

/// What a sheet has on it, or a group in it.
#[derive(Default)]
struct Layer {
    ops: String,
    open: Vec<Open>,
    alpha: u8,
}

impl Layer {
    /// Before something is drawn: say what it is in.
    fn begin(&mut self) -> &mut String {
        for o in &mut self.open {
            if !std::mem::replace(&mut o.said, true) {
                self.ops.push_str(&o.how);
            }
        }
        &mut self.ops
    }

    fn enter(&mut self, how: String) {
        self.open.push(Open { how, said: false });
    }

    fn leave(&mut self) {
        if self.open.pop().is_some_and(|o| o.said) {
            self.ops.push_str("Q\n");
        }
    }
}

struct Drawing<'a> {
    file: &'a mut File,
    list: &'a DisplayList,
    source: &'a dyn GlyphSource,
    bounds: std::collections::BTreeMap<usize, (PxRect, usize)>,
    letters: Letters,
    pictures: Pictures,
    /// The numbers of what is drawn as one, for its opacity.
    groups: Vec<usize>,
    /// How solid anything is that is not all solid.
    alphas: BTreeSet<u8>,
    /// The number of what says where all these are.
    all: usize,
}

fn colour(c: Color) -> String {
    let [r, g, b] = [c.r, c.g, c.b].map(|v| part(v.into(), 255));
    format!("{r} {g} {b} rg\n")
}

impl Drawing<'_> {
    /// What is drawn of the list in this part of it, in pixels.
    fn sheet(&mut self, seen: PxRect) -> Option<String> {
        let list = self.list;
        let mut layers = vec![Layer::default()];
        // How many turned boxes this is in: where things are is not known in them.
        let mut turned = 0_usize;
        let mut next = 0;
        for (i, item) in list.items.iter().enumerate() {
            if i < next {
                continue;
            }
            let depth = layers.iter().map(|l| l.open.len() + 1).sum::<usize>();
            let layer = layers.last_mut()?;
            let gone = |r: PxRect| turned == 0 && r.intersect(seen).is_empty();
            match item {
                Item::PushClip { rect } => layer.enter(format!("q {} W n\n", path_of(rect))),
                Item::PushRoundedClip { shape } => {
                    layer.enter(format!("q {}W n\n", path_round(shape)));
                }
                Item::PushTurn { turn } => {
                    let Some((r, end)) = self.bounds.get(&i).copied() else {
                        continue;
                    };
                    if gone(crate::turned::around(turn, r)) {
                        next = end + 1;
                        continue;
                    }
                    turned += 1;
                    layer.enter(format!("q {} cm\n", matrix(turn)));
                }
                Item::PopTurn => {
                    turned = turned.saturating_sub(1);
                    layer.leave();
                }
                Item::PopClip => layer.leave(),
                Item::PushOpacity { alpha } => {
                    let Some((r, end)) = self.bounds.get(&i).copied() else {
                        continue;
                    };
                    if gone(r) || *alpha == 0 {
                        next = end + 1;
                        continue;
                    }
                    layers.push(Layer {
                        alpha: *alpha,
                        ..Layer::default()
                    });
                }
                Item::PopOpacity => {
                    let done = layers.pop()?;
                    if done.ops.is_empty() {
                        continue;
                    }
                    let edge = 1 << 30;
                    let dict = format!(
                        "/Type /XObject /Subtype /Form /BBox [-{edge} -{edge} {edge} {edge}] \
                         /Group << /S /Transparency >> /Resources {} 0 R",
                        self.all
                    );
                    let number = self.file.stream(&dict, done.ops.as_bytes());
                    self.groups.push(number);
                    let how = self.alpha(done.alpha);
                    let ops = layers.last_mut()?.begin();
                    ops.push_str(&format!("q {how}/G{number} Do Q\n"));
                }
                Item::PushEffect { effect, .. } => {
                    let Some((r, end)) = self.bounds.get(&i).copied() else {
                        continue;
                    };
                    next = end + 1;
                    let reach = list.effects.get(*effect as usize).map_or(0, |e| e.reach());
                    let r = crate::effects::outset(r, reach);
                    if !gone(r) {
                        let r = if turned == 0 { r.intersect(seen) } else { r };
                        self.picture(layer, i..next, r);
                    }
                }
                Item::PopEffect | Item::Behind { .. } => {}
                _ => {
                    let Some(r) = item_extent(list, item).filter(|r| !gone(*r)) else {
                        continue;
                    };
                    if !self.leaf(layer, item) {
                        let r = if turned == 0 { r.intersect(seen) } else { r };
                        self.picture(layer, i..i + 1, r);
                    }
                }
            }
            if depth > DEEPEST {
                return None;
            }
        }
        layers.pop().map(|l| l.ops)
    }

    /// How something is said to be this solid.
    fn alpha(&mut self, alpha: u8) -> String {
        if alpha == 255 {
            return String::new();
        }
        self.alphas.insert(alpha);
        format!("/A{alpha} gs ")
    }

    /// Fill what `path` says in a colour.
    fn fill(&mut self, layer: &mut Layer, path: &str, color: Color, how: &str) {
        if color.a == 0 || path.is_empty() {
            return;
        }
        let alpha = self.alpha(color.a);
        let (from, to) = if alpha.is_empty() {
            ("", "")
        } else {
            ("q ", "Q\n")
        };
        let paint = colour(color);
        let ops = layer.begin();
        ops.push_str(&format!("{from}{alpha}{paint}{path}{how}\n{to}"));
    }

    /// Draw something as what it is. Whether that can be done.
    fn leaf(&mut self, layer: &mut Layer, item: &Item) -> bool {
        match item {
            Item::FillRect { rect, color } | Item::TextRun { rect, color } => {
                self.fill(layer, &path_of(rect), *color, " f");
            }
            Item::FillRoundedRect { shape, color } => {
                self.fill(layer, &path_round(shape), *color, "f");
            }
            Item::Border { rect, sides } => {
                let shape = RoundedRect::new(*rect, [Corner::SQUARE_CORNER; 4]);
                return self.border(layer, &shape, sides);
            }
            Item::RoundedBorder { shape, sides } => return self.border(layer, shape, sides),
            Item::Image { rect, image, .. } => {
                let Some(image) = self.list.images.get(*image as usize) else {
                    return true;
                };
                let px = |v: Au| u32::try_from((v.0.max(0) + 59) / 60).unwrap_or(1).max(1);
                let size = (px(rect.width), px(rect.height));
                let number = self.pictures.of(self.file, image, size);
                put_picture(layer, number, rect);
            }
            Item::GlyphRun {
                font,
                size,
                color,
                start,
                len,
            } => {
                let glyphs = self.list.run_glyphs(*start, *len).unwrap_or_default();
                if color.a == 0 || glyphs.is_empty() {
                    return true;
                }
                let size64 = u32::try_from((i64::from(size.0) * 64 + 30).div_euclid(60));
                let text = [color.r, color.g, color.b];
                let first = glyphs.first().map_or(0, |g| g.glyph_id);
                let sprite = |id| self.source.sprite(*font, id, size64.ok()?, text);
                if sprite(first).is_some() || glyphs.iter().any(|g| sprite(g.glyph_id).is_some()) {
                    return false;
                }
                let alpha = self.alpha(color.a);
                let paint = colour(*color);
                let mut ops = String::new();
                let of = (*font, i64::from(size.0));
                self.letters
                    .draw(self.file, self.source, of, glyphs, &mut ops);
                if !ops.is_empty() {
                    layer.begin().push_str(&format!("q {alpha}{paint}{ops}Q\n"));
                }
            }
            _ => return false,
        }
        true
    }

    /// A border whose sides are solid lines.
    fn border(&mut self, layer: &mut Layer, shape: &RoundedRect, sides: &[BorderSide; 4]) -> bool {
        let is_there = |s: &BorderSide| s.width.0 > 0 && s.style != BorderStyle::None;
        let there: Vec<usize> = (0..4).filter(|i| is_there(&sides[*i])).collect();
        if there.iter().any(|i| sides[*i].style != BorderStyle::Solid) {
            return false;
        }
        let Some(first) = there.first().map(|i| sides[*i].color) else {
            return true;
        };
        let widths = sides.map(|s| if is_there(&s) { s.width } else { Au(0) });
        let inner = shape.inset(widths);
        let mut ring = path_round(shape);
        if inner.rect.width.0 > 0 && inner.rect.height.0 > 0 {
            ring.push_str(&path_round(&inner));
        }
        if there.iter().all(|i| sides[*i].color == first) {
            self.fill(layer, &ring, first, "f*");
            return true;
        }
        // The sides meet on the line from the outer corner to the inner one.
        let edges = |r: &Rect| {
            let (x, y) = (i64::from(r.x.0), i64::from(r.y.0));
            let (w, h) = (i64::from(r.width.0), i64::from(r.height.0));
            [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        };
        let (outer, within) = (edges(&shape.rect), edges(&inner.rect));
        for i in there {
            let j = (i + 1) % 4;
            let corners = [outer[i], outer[j], within[j], within[i]];
            let mut side = String::new();
            for (n, (x, y)) in corners.into_iter().enumerate() {
                side.push_str(&format!("{x} {y} {} ", if n == 0 { 'm' } else { 'l' }));
            }
            layer.enter(format!("q {side}h W n\n"));
            self.fill(layer, &ring, sides[i].color, "f*");
            layer.leave();
        }
        true
    }

    /// Put what these items draw there as a picture.
    fn picture(&mut self, layer: &mut Layer, items: std::ops::Range<usize>, r: PxRect) {
        let (w, h) = (r.x1 - r.x0, r.y1 - r.y0);
        let (Ok(wide), Ok(high)) = (u32::try_from(w), u32::try_from(h)) else {
            return;
        };
        if w <= 0 || h <= 0 || w > 1 << 14 || h > 1 << 14 || w * h > MOST_PIXELS {
            return;
        }
        let list = self.list;
        let items = list.items.get(items).unwrap_or_default().to_vec();
        let letters = items.iter().any(|i| matches!(i, Item::GlyphRun { .. }));
        let mut own = DisplayList {
            items,
            glyphs: if letters {
                list.glyphs.clone()
            } else {
                Vec::new()
            },
            images: list.images.clone(),
            gradients: list.gradients.clone(),
            effects: list.effects.clone(),
        };
        let au = |v: i64| i32::try_from(v * 60).unwrap_or(0);
        own.shift_all((Au(-au(r.x0)), Au(-au(r.y0))));
        let Ok(drawn) = crate::frame::layer(&own, (wide, high), self.source) else {
            return;
        };
        let mut pixels = drawn.pixels;
        for p in pixels.as_chunks_mut::<4>().0 {
            let a = u32::from(p[3]);
            for part in &mut p[..3] {
                let v = (u32::from(*part) * 255 + a / 2).checked_div(a).unwrap_or(0);
                *part = v.min(255) as u8;
            }
        }
        let number = self.pictures.add(self.file, (wide, high, pixels));
        let rect = Rect {
            x: Au(au(r.x0)),
            y: Au(au(r.y0)),
            width: Au(au(w)),
            height: Au(au(h)),
        };
        put_picture(layer, number, &rect);
    }
}

fn put_picture(layer: &mut Layer, number: Option<usize>, r: &Rect) {
    let Some(number) = number else { return };
    let (x, y, w, h) = (r.x.0, r.y.0, r.width.0, r.height.0);
    // A picture is one unit high and wide, and its first row is the upper one.
    let y = i64::from(y) + i64::from(h);
    layer
        .begin()
        .push_str(&format!("q {w} 0 0 -{h} {x} {y} cm /I{number} Do Q\n"));
}

fn path_of(r: &Rect) -> String {
    format!("{} {} {} {} re", r.x.0, r.y.0, r.width.0, r.height.0)
}

/// Where a turned box goes, as a matrix. A PDF knows nothing of what goes away from the
/// reader: that is as large all over as it is where it is counted from.
fn matrix(turn: &Turn) -> String {
    let one = i64::from(px_layout::turn::ONE);
    let [a, b, c, d] = turn.m.map(i64::from);
    let (x, y) = (i64::from(turn.at.0.0), i64::from(turn.at.1.0));
    let (to_x, to_y) = turn.there();
    let (to_x, to_y) = (i64::from(to_x.0), i64::from(to_y.0));
    let e = (to_x * one).saturating_sub(a.saturating_mul(x).saturating_add(c.saturating_mul(y)));
    let f = (to_y * one).saturating_sub(b.saturating_mul(x).saturating_add(d.saturating_mul(y)));
    [a, b, c, d, e, f].map(|v| part(v, one)).join(" ")
}

/// How far from the ends of a corner's curve the points are that bend it, in 1/65536 of its
/// radius from the middle: for a circle the 0.5523 that everybody uses, and for the others
/// what puts the middle of the curve where it is.
fn bend(shape: CornerShape) -> i64 {
    let (CornerShape::Convex(n16) | CornerShape::Concave(n16)) = shape;
    // 2^(-16 / n16), from the square roots of a half.
    let mut middle: u64 = 1 << 31;
    let mut power = 1_u64 << 31;
    let one = 1_u64 << 31;
    let exponent = (1_u64 << 20) / u64::from(n16.max(1));
    if exponent >= 1 << 16 {
        // A corner that is cut straight, or more than that.
        return 0;
    }
    for bit in (0..16).rev() {
        power = if bit == 15 {
            (one / 2 * one).isqrt()
        } else {
            (power * one).isqrt()
        };
        if exponent >> bit & 1 == 1 {
            middle = middle * power / one;
        }
    }
    let middle = (middle >> 15) as i64;
    ((8 * middle - 4 * 65536) / 3).clamp(0, 65536)
}

/// The edge of a box whose corners are cut.
fn path_round(s: &RoundedRect) -> String {
    let r = s.rect;
    if !s.is_rounded() {
        return path_of(&r) + "\n";
    }
    let (x0, y0) = (i64::from(r.x.0), i64::from(r.y.0));
    let (x1, y1) = (x0 + i64::from(r.width.0), y0 + i64::from(r.height.0));
    let mut out = String::new();
    // The corner, which way the edge comes to it and which way it goes on.
    let corners = [
        (x0, y0, (0, -1), (1, 0)),
        (x1, y0, (1, 0), (0, 1)),
        (x1, y1, (0, 1), (-1, 0)),
        (x0, y1, (-1, 0), (0, -1)),
    ];
    for (n, ((x, y, to, on), c)) in corners.into_iter().zip(&s.corners).enumerate() {
        let (rx, ry) = if c.is_rounded() {
            (i64::from(c.rx.0), i64::from(c.ry.0))
        } else {
            (0, 0)
        };
        let (sx, sy) = (x - to.0 * rx, y - to.1 * ry);
        let (ex, ey) = (x + on.0 * rx, y + on.1 * ry);
        out.push_str(&format!("{sx} {sy} {} ", if n == 0 { 'm' } else { 'l' }));
        if rx == 0 && ry == 0 {
            continue;
        }
        let k = bend(c.shape);
        // To the corner, or for one that is bent the other way to the middle of its circle.
        let (cx, cy) = match c.shape {
            CornerShape::Convex(_) => (x, y),
            CornerShape::Concave(_) => (sx + ex - x, sy + ey - y),
        };
        let near = |from: i64, to: i64| from + (to - from) * k / 65536;
        out.push_str(&format!(
            "{} {} {} {} {ex} {ey} c ",
            near(sx, cx),
            near(sy, cy),
            near(ex, cx),
            near(ey, cy),
        ));
    }
    out + "h\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_bend_as_far_as_their_shape_says() {
        let near = |shape, to: i64| {
            let k = bend(shape);
            assert!((k - to).abs() < 40, "{shape:?}: {k}, not {to}");
        };
        near(CornerShape::ROUND, 36195);
        near(CornerShape::SQUIRCLE, 59582);
        assert_eq!(bend(CornerShape::BEVEL), 0);
    }

    #[test]
    fn only_addresses_that_lead_somewhere_are_in_a_file() {
        let a = address("https://site.test/a(1)").unwrap();
        assert_eq!(a, "https://site.test/a\\(1\\)");
        for to in [
            "javascript:x()",
            "file:///etc",
            "https://a.test/\u{1F}",
            "#a",
        ] {
            assert_eq!(address(to), None, "{to}");
        }
    }

    /// A font whose glyphs are squares, `a` to `z`, half as wide as they are apart.
    struct Squares;

    impl GlyphSource for Squares {
        fn units_per_em(&self, _: crate::FontId) -> Option<u32> {
            Some(1000)
        }
        fn outline(&self, _: crate::FontId, _: u32) -> Option<Vec<crate::glyph::PathCmd>> {
            use crate::glyph::{PathCmd as C, Pt};
            let p = |x, y| Pt { x, y };
            Some(vec![
                C::MoveTo(p(0, 0)),
                C::LineTo(p(300, 0)),
                C::QuadTo(p(300, 600), p(0, 600)),
                C::Close,
            ])
        }
        fn advance(&self, _: crate::FontId, _: u32) -> Option<u32> {
            Some(600)
        }
        fn characters(&self, _: crate::FontId) -> Vec<(u32, char)> {
            ('a'..='z').zip(1..).map(|(c, g)| (g, c)).collect()
        }
    }

    fn px(v: i32) -> Au {
        px_layout::geom::px(v)
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x: px(x),
            y: px(y),
            width: px(w),
            height: px(h),
        }
    }

    const FORM: Form = Form {
        size: (Au(816 * 60), Au(1056 * 60)),
        margins: [Au(48 * 60); 4],
        zoom: 200,
    };

    /// Two sheets of a list, with everything that is packed in the file in the clear.
    fn written(items: &[Item], letters: &str, links: &[Link]) -> String {
        let mut list = DisplayList::new();
        let glyphs: Vec<_> = letters
            .bytes()
            .zip(0..)
            .map(|(c, i)| crate::PositionedGlyph {
                glyph_id: u32::from(c - b'a') + 1,
                x: Au(1000 + i * 600),
                y: Au(3000),
            })
            .collect();
        for item in items {
            list.push(*item);
        }
        if !glyphs.is_empty() {
            list.push_glyph_run(crate::FontId(3), Au(1000), Color::BLACK, &glyphs);
        }
        let parts = [(px(0), px(1000)), (px(1000), px(1500))];
        let write = || write("A (b)", &FORM, &list, (&parts, links), &Squares, 1 << 20);
        let file = write().unwrap();
        assert_eq!(Some(&file), write().as_ref(), "the same makes the same");
        // Where each object is said to be is where it is.
        let text = String::from_utf8_lossy(&file[file.len() - 30..]).into_owned();
        let at = text.split("startxref\n").nth(1).unwrap();
        let table: usize = at.split('\n').next().unwrap().parse().unwrap();
        let table = std::str::from_utf8(&file[table..]).unwrap();
        for (n, line) in table
            .lines()
            .skip(3)
            .take_while(|l| l.ends_with("n "))
            .enumerate()
        {
            let at: usize = line.split(' ').next().unwrap().parse().unwrap();
            assert!(file[at..].starts_with(format!("{} 0 obj\n", n + 1).as_bytes()));
        }
        let mut out = String::new();
        let mut rest = &file[..];
        let find = |b: &[u8], what: &[u8]| b.windows(what.len()).position(|w| w == what);
        while let Some(at) = find(rest, b"stream\n") {
            out.push_str(&String::from_utf8_lossy(&rest[..at]));
            let end = at + 7 + find(&rest[at + 7..], b"\nendstream").unwrap();
            let packed = &rest[at + 7..end];
            let plain = crate::png::inflate(&packed[2..packed.len() - 4], 1 << 24).unwrap();
            out.push_str(&String::from_utf8_lossy(&plain));
            rest = &rest[end + 10..];
        }
        out + &String::from_utf8_lossy(rest)
    }

    #[test]
    fn letters_are_letters_and_each_is_there_once() {
        let file = written(&[], "abba", &[]);
        assert_eq!(file.matches(" d1\n").count(), 2);
        // Together, because each starts where the last one ends.
        assert!(
            file.contains("Tf 1 0 0 -1 1000 3000 Tm [<01020201>] TJ"),
            "{file}"
        );
        assert!(file.contains("<01> <0061>\n<02> <0062>"));
        // Three units to one of the font, so that the curve is the same one.
        assert!(
            file.contains("1800 0 0 0 900 1800 d1\n0 0 m\n900 0 l\n"),
            "{file}"
        );
        assert!(file.contains("900 1200 600 1800 0 1800 c\n"), "{file}");
    }

    #[test]
    fn a_sheet_has_what_is_on_it() {
        let red = Color {
            r: 255,
            ..Color::BLACK
        };
        let fill = |y, color| Item::FillRect {
            rect: rect(10, y, 20, 30),
            color,
        };
        let clip = Item::PushClip {
            rect: rect(0, 1200, 9, 9),
        };
        let inside = Color { a: 128, ..red };
        let items = [
            fill(100, red),
            clip,
            fill(1200, inside),
            Item::PopClip,
            clip,
            Item::PopClip,
        ];
        let file = written(&items, "", &[]);
        assert_eq!(file.matches("600 6000 1200 1800 re f").count(), 1);
        assert_eq!(file.matches("600 72000 1200 1800 re f").count(), 1);
        // A clip with nothing in it is not said.
        assert_eq!(file.matches("0 72000 540 540 re W n").count(), 1);
        assert!(file.contains("/A128 gs 1 0 0 rg"));
        // Half an inch from the corner, at half its size.
        assert!(
            file.contains("q 0.00625 0 0 -0.00625 36 756 cm\n0 0 "),
            "{file}"
        );
        assert!(file.contains("36 1131 cm\n0 60000 "), "{file}");
        assert!(file.contains("/Count 2 "));
        assert!(file.contains("/Title <FEFF0041002000280062"));
    }

    #[test]
    fn what_is_drawn_as_one_is_one() {
        let fill = Item::FillRect {
            rect: rect(0, 0, 5, 5),
            color: Color::BLACK,
        };
        let group = [Item::PushOpacity { alpha: 51 }, fill, Item::PopOpacity];
        let file = written(&group, "", &[]);
        assert!(file.contains("/Group << /S /Transparency >>"));
        assert!(file.contains("/A51 << /ca 0.2 >>"));
        let shadow = Item::Shadow {
            shape: RoundedRect::new(rect(20, 20, 30, 30), [Corner::SQUARE_CORNER; 4]),
            edge: RoundedRect::new(rect(20, 20, 30, 30), [Corner::SQUARE_CORNER; 4]),
            blur: px(8),
            color: Color::BLACK,
            inset: false,
        };
        // A picture, with how solid each pixel is, and two alike are one.
        let file = written(&[shadow, shadow], "", &[]);
        assert_eq!(file.matches("/Subtype /Image").count(), 2);
        assert_eq!(file.matches("/SMask").count(), 1);
        assert_eq!(file.matches(" Do Q").count(), 2);
    }

    #[test]
    fn links_lead_where_they_led() {
        let link = |to: &str| Link {
            rect: rect(0, 900, 100, 200),
            to: to.to_owned(),
        };
        let file = written(&[], "", &[link("https://site.test/"), link("javascript:x")]);
        // It is on both sheets, on each as far as it is there.
        assert_eq!(file.matches("/URI (https://site.test/)").count(), 2);
        assert!(file.contains("/Rect [36 381 73.5 418.5]"), "{file}");
        assert!(file.contains("/Rect [36 718.5 73.5 756]"), "{file}");
    }

    #[test]
    fn a_file_that_is_too_long_is_none() {
        let list = DisplayList::new();
        let parts = [(px(0), px(10))];
        assert!(write("", &FORM, &list, (&parts, &[]), &Squares, 100).is_none());
    }
}
