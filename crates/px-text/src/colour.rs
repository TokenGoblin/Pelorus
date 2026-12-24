//! Glyphs that have colours of their own: emoji.
//!
//! A font has them as pictures (`CBDT`, `sbix`) or as shapes that are filled one over the
//! other (`COLR`). This turns either into something that can be drawn without knowing the
//! tables. The numbers come from `skrifa`, which reads the tables; what a gradient has at a
//! point is worked out here.

use std::collections::HashMap;
use std::sync::Arc;

use skrifa::bitmap::{BitmapData, BitmapGlyph, Origin};
use skrifa::color::{Brush, ColorPainter, ColorStop, CompositeMode, Extend, Transform};
use skrifa::raw::tables::colr::{Colr, Paint};
use skrifa::raw::types::BoundingBox;
use skrifa::raw::{TableProvider, tables::cpal};
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::font::Font;
use crate::glyf::{Outline, PathCmd, Pt};

/// What a font unit is cut into in what is here, since a shape may be drawn much smaller
/// than it was made.
pub const FINE: i32 = 16;

/// The most steps that one glyph may take.
const MAX_STEPS: usize = 4096;
/// And the most points in all of them.
const MAX_POINTS: usize = 200_000;
/// How far from the origin a point may be, in [`FINE`]ths.
const FAR: f64 = 16_000_000.0;

/// A glyph with colours of its own.
#[derive(Clone, Debug)]
pub enum Coloured {
    Picture(Picture),
    /// What to do, in order.
    Drawing(Vec<Step>),
}

/// A picture, and where it goes: in [`FINE`]ths of a font unit from the origin, y up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub png: Vec<u8>,
    pub left: i32,
    /// The upper edge.
    pub top: i32,
    pub wide: i32,
    pub high: i32,
}

#[derive(Clone, Debug)]
pub enum Step {
    Fill(Shape),
    /// What comes next is put together by itself first, until [`Step::Pop`].
    Push(Blend),
    Pop,
}

/// Something that is filled. The outlines are in [`FINE`]ths of a font unit.
#[derive(Clone, Debug)]
pub struct Shape {
    pub outline: Outline,
    /// It shows only inside all of these.
    pub within: Vec<Outline>,
    pub fill: Fill,
}

/// How something that was put together by itself goes with what was there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// This much of it, and this much of what was there.
    Parts(Part, Part),
    Screen,
    Multiply,
}

/// How much there is left of one of two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    None,
    All,
    /// Where the other is.
    Inside,
    /// Where the other is not.
    Outside,
}

/// A colour of the font, or the one that the text has, this solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Own([u8; 4]),
    Text(u8),
}

impl Tint {
    fn solid(self, text: [u8; 3]) -> [u8; 4] {
        match (self, text) {
            (Self::Own(c), _) => c,
            (Self::Text(a), [r, g, b]) => [r, g, b, a],
        }
    }
}

#[derive(Clone, Debug)]
pub enum Fill {
    Plain(Tint),
    Blend(Gradient),
}

/// Colours that go into each other.
#[derive(Clone, Debug)]
pub struct Gradient {
    /// From where a point is to where that is for the gradient.
    back: [f64; 6],
    along: Along,
    stops: Vec<(f64, Tint)>,
    extend: Extend,
}

#[derive(Clone, Copy, Debug)]
enum Along {
    Line {
        from: (f64, f64),
        by: (f64, f64),
    },
    Circles {
        from: (f64, f64, f64),
        by: (f64, f64, f64),
    },
    Round {
        at: (f64, f64),
        from: f64,
        to: f64,
    },
}

impl Fill {
    /// Red, green, blue and how solid it is at a point, where the text is this colour.
    #[must_use]
    pub fn at(&self, x: i32, y: i32, text: [u8; 3]) -> [u8; 4] {
        match self {
            Self::Plain(tint) => tint.solid(text),
            Self::Blend(g) => {
                let (x, y) = apply(&g.back, f64::from(x), f64::from(y));
                g.along.place(x, y).map_or([0; 4], |t| g.colour(t, text))
            }
        }
    }
}

impl Along {
    /// How far along the gradient a point is.
    fn place(self, x: f64, y: f64) -> Option<f64> {
        let t = match self {
            Self::Line { from, by } => {
                let long = by.0 * by.0 + by.1 * by.1;
                ((x - from.0) * by.0 + (y - from.1) * by.1) / long
            }
            Self::Circles { from, by } => {
                let (px, py) = (x - from.0, y - from.1);
                let a = by.0 * by.0 + by.1 * by.1 - by.2 * by.2;
                let b = px * by.0 + py * by.1 + from.2 * by.2;
                let c = px * px + py * py - from.2 * from.2;
                let fits = |t: &f64| from.2 + t * by.2 >= 0.0;
                if a.abs() < 1e-9 {
                    Some(c / (2.0 * b)).filter(fits)?
                } else {
                    let root = (b * b - a * c).sqrt();
                    let (one, other) = ((b + root) / a, (b - root) / a);
                    let both = [one.max(other), one.min(other)];
                    both.into_iter().find(fits)?
                }
            }
            Self::Round { at, from, to } => (degrees(x - at.0, at.1 - y) - from) / (to - from),
        };
        t.is_finite().then_some(t)
    }
}

/// The direction of a point, from 0 up to 360. The one of the standard library is that of
/// the system, and those do not all give the same last digits.
fn degrees(x: f64, y: f64) -> f64 {
    let (a, b) = (x.abs(), y.abs());
    if a.max(b) <= 0.0 {
        return 0.0;
    }
    let z = a.min(b) / a.max(b);
    let q = z * z;
    let sum = 0.999_866 + q * (-0.330_299_5 + q * (0.180_141 + q * (-0.085_133 + q * 0.020_835_1)));
    let low = z * sum * (180.0 / std::f64::consts::PI);
    let first = if b > a { 90.0 - low } else { low };
    let half = if x < 0.0 { 180.0 - first } else { first };
    if y < 0.0 { 360.0 - half } else { half }
}

impl Gradient {
    fn colour(&self, t: f64, text: [u8; 3]) -> [u8; 4] {
        let t = match self.extend {
            Extend::Repeat => t.rem_euclid(1.0),
            Extend::Reflect => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
            _ => t,
        };
        let next = self.stops.partition_point(|(at, _)| *at <= t);
        let after = self.stops.get(next);
        let before = next.checked_sub(1).and_then(|i| self.stops.get(i));
        let (Some(b), Some(a)) = (before, after) else {
            let only = before.or(after);
            return only.map_or([0; 4], |(_, c)| c.solid(text));
        };
        let part = (t - b.0) / (a.0 - b.0);
        let (from, to) = (b.1.solid(text), a.1.solid(text));
        let mix = |f: f64, t: f64| f + (t - f) * part;
        let [.., fa] = from;
        let [.., ta] = to;
        let alpha = mix(f64::from(fa), f64::from(ta));
        let mut out = [0; 4];
        for (o, (f, t)) in out.iter_mut().zip(from.into_iter().zip(to)) {
            // What is less solid counts for less.
            let v = mix(f64::from(f) * f64::from(fa), f64::from(t) * f64::from(ta));
            *o = if alpha > 0.0 { byte(v / alpha) } else { 0 };
        }
        let [r, g, b, _] = out;
        [r, g, b, byte(alpha)]
    }
}

fn byte(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

fn apply(m: &[f64; 6], x: f64, y: f64) -> (f64, f64) {
    let [xx, yx, xy, yy, dx, dy] = m;
    (xx * x + xy * y + dx, yx * x + yy * y + dy)
}

/// First `b`, then `a`.
fn after(a: &[f64; 6], b: &[f64; 6]) -> [f64; 6] {
    let [xx, yx, xy, yy, dx, dy] = b;
    let (dx, dy) = apply(a, *dx, *dy);
    let [axx, ayx, axy, ayy, ..] = a;
    let turned = |x: f64, y: f64| (axx * x + axy * y, ayx * x + ayy * y);
    let ((xx, yx), (xy, yy)) = (turned(*xx, *yx), turned(*xy, *yy));
    [xx, yx, xy, yy, dx, dy]
}

fn undo(m: &[f64; 6]) -> Option<[f64; 6]> {
    let [xx, yx, xy, yy, dx, dy] = m;
    let d = xx * yy - xy * yx;
    let out = [
        yy / d,
        -yx / d,
        -xy / d,
        xx / d,
        (xy * dy - yy * dx) / d,
        (yx * dx - xx * dy) / d,
    ];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

impl Font {
    /// What a glyph looks like that has colours of its own. `None` for one that has the
    /// colour of the text.
    #[must_use]
    pub fn coloured(&self, glyph: u16) -> Option<Coloured> {
        if !self.has_colours() {
            return None;
        }
        let data: &Arc<[u8]> = self.bytes();
        let font = FontRef::new(data).ok()?;
        let id = GlyphId::from(glyph);
        if let Some(drawing) = self.drawing(&font, id) {
            return Some(Coloured::Drawing(drawing));
        }
        self.picture(&font, id).map(Coloured::Picture)
    }

    fn picture(&self, font: &FontRef<'_>, id: GlyphId) -> Option<Picture> {
        let largest = font
            .bitmap_strikes()
            .iter()
            .filter_map(|s| s.get(id))
            .max_by(|a: &BitmapGlyph<'_>, b| a.ppem_y.total_cmp(&b.ppem_y))?;
        let g = largest;
        let BitmapData::Png(png) = g.data else {
            return None;
        };
        let upem = f64::from(self.units_per_em());
        let (x_unit, y_unit) = (upem / f64::from(g.ppem_x), upem / f64::from(g.ppem_y));
        let left = f64::from(g.bearing_x) + f64::from(g.inner_bearing_x) * x_unit;
        let edge = f64::from(g.bearing_y) + f64::from(g.inner_bearing_y) * y_unit;
        let high = f64::from(g.height) * y_unit;
        let top = match g.placement_origin {
            Origin::TopLeft => edge,
            Origin::BottomLeft => edge + high,
        };
        Some(Picture {
            png: png.to_vec(),
            left: fine(left)?,
            top: fine(top)?,
            wide: fine(f64::from(g.width) * x_unit).filter(|v| *v > 0)?,
            high: fine(high).filter(|v| *v > 0)?,
        })
    }

    fn drawing(&self, font: &FontRef<'_>, id: GlyphId) -> Option<Vec<Step>> {
        let glyph = font.color_glyphs().get(id)?;
        let colr = font.colr().ok()?;
        if let Some((root, at)) = colr.v1_base_glyph(id)
            && work(&colr, &root, at, &mut HashMap::new(), 0) > MAX_STEPS
        {
            return None;
        }
        let mut painter = Painter {
            font: self,
            colours: colours(font),
            at: vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]],
            within: Vec::new(),
            steps: Vec::new(),
            points: 0,
        };
        let coords = self.coords();
        let at = skrifa::instance::LocationRef::new(&coords);
        glyph.paint(at, &mut painter).ok()?;
        Some(painter.steps)
    }
}

/// The first palette of the font.
fn colours(font: &FontRef<'_>) -> Vec<[u8; 4]> {
    let read = |cpal: cpal::Cpal<'_>| {
        let start = usize::from(cpal.color_record_indices().first()?.get());
        let records = cpal.color_records_array()?.ok()?;
        let end = start.checked_add(usize::from(cpal.num_palette_entries()))?;
        let own = |c: &cpal::ColorRecord| [c.red, c.green, c.blue, c.alpha];
        Some(records.get(start..end)?.iter().map(own).collect())
    };
    font.cpal().ok().and_then(read).unwrap_or_default()
}

/// How many steps it takes to draw a part of a glyph. A part may be in a hundred others,
/// and those in a hundred more, so this is known before anything is drawn.
fn work(
    colr: &Colr<'_>,
    paint: &Paint<'_>,
    at: usize,
    known: &mut HashMap<usize, usize>,
    depth: usize,
) -> usize {
    const ENDLESS: usize = usize::MAX;
    if let Some(n) = known.get(&at) {
        return *n;
    }
    if depth > 64 {
        return ENDLESS;
    }
    // One that leads back to itself.
    known.insert(at, ENDLESS);
    let mut sum = 1_usize;
    let mut add = |child: Option<(Paint<'_>, usize)>, known: &mut HashMap<usize, usize>| {
        if let Some((p, at)) = child {
            sum = sum.saturating_add(work(colr, &p, at, known, depth + 1));
        }
    };
    macro_rules! inside {
        ($p:expr) => {{
            let here = $p.offset_data().as_ref().as_ptr() as usize;
            let child = $p.paint().ok();
            let at = here.wrapping_add($p.paint_offset().to_u32() as usize);
            add(child.map(|c| (c, at)), known);
        }};
    }
    match paint {
        Paint::ColrLayers(p) => {
            let first = p.first_layer_index() as usize;
            for i in 0..usize::from(p.num_layers()) {
                add(first.checked_add(i).and_then(|i| colr.v1_layer(i)), known);
            }
        }
        Paint::ColrGlyph(p) => add(colr.v1_base_glyph(p.glyph_id().into()), known),
        Paint::Composite(p) => {
            let here = p.offset_data().as_ref().as_ptr() as usize;
            let source = here.wrapping_add(p.source_paint_offset().to_u32() as usize);
            add(p.source_paint().ok().map(|c| (c, source)), known);
            let under = here.wrapping_add(p.backdrop_paint_offset().to_u32() as usize);
            add(p.backdrop_paint().ok().map(|c| (c, under)), known);
        }
        Paint::Glyph(p) => inside!(p),
        Paint::Glyph2(p) => inside!(p),
        Paint::Transform(p) => inside!(p),
        Paint::VarTransform(p) => inside!(p),
        Paint::Translate(p) => inside!(p),
        Paint::VarTranslate(p) => inside!(p),
        Paint::Scale(p) => inside!(p),
        Paint::VarScale(p) => inside!(p),
        Paint::ScaleAroundCenter(p) => inside!(p),
        Paint::VarScaleAroundCenter(p) => inside!(p),
        Paint::ScaleUniform(p) => inside!(p),
        Paint::VarScaleUniform(p) => inside!(p),
        Paint::ScaleUniformAroundCenter(p) => inside!(p),
        Paint::VarScaleUniformAroundCenter(p) => inside!(p),
        Paint::Rotate(p) => inside!(p),
        Paint::VarRotate(p) => inside!(p),
        Paint::RotateAroundCenter(p) => inside!(p),
        Paint::VarRotateAroundCenter(p) => inside!(p),
        Paint::Skew(p) => inside!(p),
        Paint::VarSkew(p) => inside!(p),
        Paint::SkewAroundCenter(p) => inside!(p),
        Paint::VarSkewAroundCenter(p) => inside!(p),
        Paint::Solid(_)
        | Paint::VarSolid(_)
        | Paint::LinearGradient(_)
        | Paint::VarLinearGradient(_)
        | Paint::RadialGradient(_)
        | Paint::VarRadialGradient(_)
        | Paint::SweepGradient(_)
        | Paint::VarSweepGradient(_) => {}
    }
    known.insert(at, sum);
    sum
}

/// Font units in [`FINE`]ths.
fn fine(v: f64) -> Option<i32> {
    let v = (v * f64::from(FINE)).round();
    (v.abs() <= FAR).then_some(v as i32)
}

enum Within {
    Glyph(Outline),
    /// Only says where nothing is, so it matters where there is nothing else.
    Box(Outline),
}

struct Painter<'a> {
    font: &'a Font,
    colours: Vec<[u8; 4]>,
    /// Where the glyph is for what is drawn now; the innermost is the last.
    at: Vec<[f64; 6]>,
    within: Vec<Within>,
    steps: Vec<Step>,
    points: usize,
}

impl Painter<'_> {
    fn now(&self) -> [f64; 6] {
        let still = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        self.at.last().copied().unwrap_or(still)
    }

    fn placed(&self, outline: &Outline) -> Outline {
        let m = self.now();
        let put = |p: Pt| {
            let (x, y) = apply(&m, f64::from(p.x), f64::from(p.y));
            Pt {
                x: fine(x).unwrap_or(0),
                y: fine(y).unwrap_or(0),
            }
        };
        let each = outline.commands.iter().map(|c| match *c {
            PathCmd::MoveTo(a) => PathCmd::MoveTo(put(a)),
            PathCmd::LineTo(a) => PathCmd::LineTo(put(a)),
            PathCmd::QuadTo(a, b) => PathCmd::QuadTo(put(a), put(b)),
            PathCmd::Close => PathCmd::Close,
        });
        Outline {
            commands: each.collect(),
        }
    }

    fn step(&mut self, step: Step) {
        if self.steps.len() < MAX_STEPS {
            self.steps.push(step);
        }
    }

    fn tint(&self, index: u16, alpha: f32) -> Tint {
        let by = f64::from(alpha);
        if index == u16::MAX {
            return Tint::Text(byte(255.0 * by));
        }
        let own = self.colours.get(usize::from(index)).copied();
        let [r, g, b, a] = own.unwrap_or([0; 4]);
        Tint::Own([r, g, b, byte(f64::from(a) * by)])
    }

    fn gradient(&self, along: Along, stops: &[ColorStop], extend: Extend) -> Fill {
        let place = |s: &ColorStop| (f64::from(s.offset), self.tint(s.palette_index, s.alpha));
        let stops: Vec<_> = stops.iter().map(place).collect();
        // What is drawn is in finer units than the gradient.
        let scale = 1.0 / f64::from(FINE);
        let back = undo(&self.now()).map(|m| after(&m, &[scale, 0.0, 0.0, scale, 0.0, 0.0]));
        match (back, stops.last()) {
            (Some(back), Some(_)) => Fill::Blend(Gradient {
                back,
                along,
                stops,
                extend,
            }),
            (_, last) => Fill::Plain(last.map_or(Tint::Own([0; 4]), |(_, c)| *c)),
        }
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let m = transform.elements().map(f64::from);
        self.at.push(after(&self.now(), &m));
    }

    fn pop_transform(&mut self) {
        self.at.pop();
    }

    fn push_clip_glyph(&mut self, id: GlyphId) {
        let id = u16::try_from(id.to_u32()).ok();
        let outline = id.and_then(|id| self.font.outline(id).ok());
        let outline = outline.unwrap_or_default();
        self.points = self.points.saturating_add(outline.commands.len());
        let outline = if self.points > MAX_POINTS {
            Outline::default()
        } else {
            self.placed(&outline)
        };
        self.within.push(Within::Glyph(outline));
    }

    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        let at = |x: f32, y: f32| Pt {
            x: x.round() as i32,
            y: y.round() as i32,
        };
        let commands = vec![
            PathCmd::MoveTo(at(b.x_min, b.y_min)),
            PathCmd::LineTo(at(b.x_max, b.y_min)),
            PathCmd::LineTo(at(b.x_max, b.y_max)),
            PathCmd::LineTo(at(b.x_min, b.y_max)),
            PathCmd::Close,
        ];
        let outline = self.placed(&Outline { commands });
        self.within.push(Within::Box(outline));
    }

    fn pop_clip(&mut self) {
        self.within.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let glyph = |w: &Within| match w {
            Within::Glyph(o) => Some(o.clone()),
            Within::Box(_) => None,
        };
        let mut within: Vec<Outline> = self.within.iter().filter_map(glyph).collect();
        let whole = self.within.iter().find_map(|w| match w {
            Within::Box(o) => Some(o.clone()),
            Within::Glyph(_) => None,
        });
        let Some(outline) = within.pop().or(whole) else {
            return;
        };
        if outline.is_empty() {
            return;
        }
        let point = |p: skrifa::raw::types::Point<f32>| (f64::from(p.x), f64::from(p.y));
        let fill = match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => Fill::Plain(self.tint(palette_index, alpha)),
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => {
                let (from, to) = (point(p0), point(p1));
                let by = (to.0 - from.0, to.1 - from.1);
                self.gradient(Along::Line { from, by }, color_stops, extend)
            }
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => {
                let (a, b) = (point(c0), point(c1));
                let (r0, r1) = (f64::from(r0), f64::from(r1));
                let along = Along::Circles {
                    from: (a.0, a.1, r0),
                    by: (b.0 - a.0, b.1 - a.1, r1 - r0),
                };
                self.gradient(along, color_stops, extend)
            }
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => {
                let along = Along::Round {
                    at: point(c0),
                    from: f64::from(start_angle),
                    to: f64::from(end_angle),
                };
                self.gradient(along, color_stops, extend)
            }
        };
        self.step(Step::Fill(Shape {
            outline,
            within,
            fill,
        }));
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        use Part::{All, Inside, None, Outside};
        self.step(Step::Push(match mode {
            CompositeMode::Clear => Blend::Parts(None, None),
            CompositeMode::Src => Blend::Parts(All, None),
            CompositeMode::Dest => Blend::Parts(None, All),
            CompositeMode::DestOver => Blend::Parts(Outside, All),
            CompositeMode::SrcIn => Blend::Parts(Inside, None),
            CompositeMode::DestIn => Blend::Parts(None, Inside),
            CompositeMode::SrcOut => Blend::Parts(Outside, None),
            CompositeMode::DestOut => Blend::Parts(None, Outside),
            CompositeMode::SrcAtop => Blend::Parts(Inside, Outside),
            CompositeMode::DestAtop => Blend::Parts(Outside, Inside),
            CompositeMode::Xor => Blend::Parts(Outside, Outside),
            CompositeMode::Plus => Blend::Parts(All, All),
            CompositeMode::Screen => Blend::Screen,
            CompositeMode::Multiply => Blend::Multiply,
            // The others make what is there lighter or darker, which no font seen so far
            // asks for: this shows what they would work on.
            _ => Blend::Parts(All, Outside),
        }));
    }

    fn pop_layer(&mut self) {
        self.step(Step::Pop);
    }
}

#[cfg(test)]
mod tests {
    use super::degrees;

    #[test]
    fn a_direction_is_that_of_the_library_but_for_the_last_digits() {
        for i in 0..720 {
            let was = f64::from(i) / 2.0;
            let (y, x) = was.to_radians().sin_cos();
            assert!((degrees(x * 300.0, y * 300.0) - was).abs() < 0.002, "{was}");
        }
        assert_eq!(degrees(0.0, 0.0).to_bits(), 0);
    }
}
