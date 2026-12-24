//! Glyphs that have colours of their own (emoji), made into small pictures.
//!
//! What a font says of one comes from [`px_text::colour`]: a picture, or shapes that are
//! filled one over the other. Either is drawn once for each size and kept.

use px_text::colour::{Blend, Coloured, FINE, Part, Picture, Shape, Step};

use crate::display_list::{ImageData, ImageFilter};
use crate::glyph::{Mask, PathCmd, Pt, Scale, rasterize_glyph};

/// The widest and the highest that one is drawn.
const MOST: i64 = 1024;
/// How deep what is put together by itself may be in each other.
const DEPTH: usize = 8;

/// A glyph as it is drawn. The colours are times how solid they are.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Sprite {
    /// Where its corner is from the origin of the glyph, in pixels, y down.
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Sprite {
    fn blank((x0, y0, x1, y1): (i32, i32, i32, i32)) -> Option<Self> {
        let (w, h) = (i64::from(x1) - i64::from(x0), i64::from(y1) - i64::from(y0));
        if !(1..=MOST).contains(&w) || !(1..=MOST).contains(&h) {
            return None;
        }
        Some(Self {
            left: x0,
            top: y0,
            width: w as u32,
            height: h as u32,
            rgba: vec![0; (w * h * 4) as usize],
        })
    }
}

/// Draw a glyph in a size. `text` is the colour of the text, which some of its parts may
/// have.
#[must_use]
pub fn sprite(glyph: &Coloured, scale: Scale, text: [u8; 3]) -> Option<Sprite> {
    let scale = Scale {
        size64: scale.size64,
        units_per_em: scale.units_per_em.checked_mul(FINE as u32)?,
    };
    match glyph {
        Coloured::Picture(p) => picture(p, scale),
        Coloured::Drawing(steps) => drawing(steps, scale, text),
    }
}

/// Pixels of so many of the font's units, half up.
fn pixels(units: i64, scale: Scale) -> i64 {
    let by = i64::from(scale.units_per_em) * 64;
    (2 * units * i64::from(scale.size64) + by).div_euclid(2 * by)
}

fn picture(p: &Picture, scale: Scale) -> Option<Sprite> {
    if scale.units_per_em == 0 {
        return None;
    }
    let px = |v: i64| i32::try_from(pixels(v, scale)).ok();
    let (left, top) = (px(p.left.into())?, px(-i64::from(p.top))?);
    // The edges are where pixels are, and what is small is still there.
    let right = px(i64::from(p.left) + i64::from(p.wide))?.max(left.checked_add(1)?);
    let bottom = px(i64::from(p.high) - i64::from(p.top))?.max(top.checked_add(1)?);
    let mut out = Sprite::blank((left, top, right, bottom))?;
    let limits = px_image::Limits::default();
    let decoded = px_image::decode(&p.png, &limits).ok()?;
    let image = decoded.first_image()?;
    let data = ImageData {
        width: image.width,
        height: image.height,
        natural: (image.width, image.height),
        rgba: image.rgba.clone(),
    };
    let (w, h) = (out.width, out.height);
    let colours = crate::image::scale(&data, w, h, (0, w), (0, h), ImageFilter::Smooth);
    for (o, c) in out.rgba.as_chunks_mut::<4>().0.iter_mut().zip(colours) {
        *o = solid([c.r, c.g, c.b, c.a], 255);
    }
    Some(out)
}

/// A colour times how solid it is, seen through `cover`.
fn solid([r, g, b, a]: [u8; 4], cover: u32) -> [u8; 4] {
    let a = (u32::from(a) * cover + 127) / 255;
    let by = |v: u8| ((u32::from(v) * a + 127) / 255) as u8;
    [by(r), by(g), by(b), a as u8]
}

fn mask(outline: &px_text::Outline, scale: Scale) -> Option<Mask> {
    let p = |p: px_text::Pt| Pt { x: p.x, y: p.y };
    let commands = outline.commands.iter().map(|c| match *c {
        px_text::PathCmd::MoveTo(a) => PathCmd::MoveTo(p(a)),
        px_text::PathCmd::LineTo(a) => PathCmd::LineTo(p(a)),
        px_text::PathCmd::QuadTo(a, b) => PathCmd::QuadTo(p(a), p(b)),
        px_text::PathCmd::Close => PathCmd::Close,
    });
    rasterize_glyph(&commands.collect::<Vec<_>>(), scale, (0, 0)).ok()
}

fn drawing(steps: &[Step], scale: Scale, text: [u8; 3]) -> Option<Sprite> {
    // Which pixels any of it is in.
    let mut masks = Vec::with_capacity(steps.len());
    let mut all: Option<(i32, i32, i32, i32)> = None;
    for step in steps {
        let m = match step {
            Step::Fill(s) => mask(&s.outline, scale).filter(|m| m.width > 0),
            _ => None,
        };
        if let Some(m) = &m {
            let right = m.left.saturating_add(i32::try_from(m.width).ok()?);
            let bottom = m.top.saturating_add(i32::try_from(m.height).ok()?);
            let was = all.unwrap_or((m.left, m.top, right, bottom));
            all = Some((
                was.0.min(m.left),
                was.1.min(m.top),
                was.2.max(right),
                was.3.max(bottom),
            ));
        }
        masks.push(m);
    }
    let mut out = Sprite::blank(all?)?;
    // What is put together by itself, and how each goes on what is under it.
    let mut under: Vec<(Vec<u8>, Blend)> = Vec::new();
    // Pushed deeper than is kept.
    let mut lost = 0_usize;
    for (step, m) in steps.iter().zip(masks) {
        match step {
            Step::Fill(shape) => {
                if let Some(m) = m {
                    fill(&mut out, shape, &m, scale, text);
                }
            }
            Step::Push(_) if under.len() >= DEPTH => lost += 1,
            Step::Push(blend) => {
                let empty = vec![0; out.rgba.len()];
                under.push((std::mem::replace(&mut out.rgba, empty), *blend));
            }
            Step::Pop if lost > 0 => lost -= 1,
            Step::Pop => {
                if let Some((mut below, blend)) = under.pop() {
                    let each = below.as_chunks_mut::<4>().0.iter_mut();
                    for (b, s) in each.zip(out.rgba.as_chunks::<4>().0) {
                        put(b, s, blend);
                    }
                    out.rgba = below;
                }
            }
        }
    }
    Some(out)
}

/// Fill the pixels of `m`, which is `shape`'s.
fn fill(out: &mut Sprite, shape: &Shape, m: &Mask, scale: Scale, text: [u8; 3]) {
    let within: Vec<Mask> = shape
        .within
        .iter()
        .map(|o| mask(o, scale).unwrap_or_default())
        .collect();
    // From the middle of a pixel to the font's units.
    let units = |px: i64| {
        let v = (2 * px + 1) * 32 * i64::from(scale.units_per_em);
        i32::try_from(v / i64::from(scale.size64.max(1))).unwrap_or(0)
    };
    for y in 0..m.height {
        let down = i64::from(m.top) + i64::from(y);
        for x in 0..m.width {
            let right = i64::from(m.left) + i64::from(x);
            let mut cover = u32::from(m.coverage(x, y).unwrap_or(0));
            for w in &within {
                let at = |v: i64, from: i32| u32::try_from(v - i64::from(from)).ok();
                let has = at(right, w.left)
                    .zip(at(down, w.top))
                    .and_then(|(x, y)| w.coverage(x, y));
                cover = (cover * u32::from(has.unwrap_or(0)) + 127) / 255;
            }
            if cover == 0 {
                continue;
            }
            let colour = shape.fill.at(units(right), -units(down), text);
            let row = (down - i64::from(out.top)) * i64::from(out.width);
            let i = (row + right - i64::from(out.left)) as usize * 4;
            if let Some(under) = out.rgba.get_mut(i..i + 4) {
                let over = Blend::Parts(Part::All, Part::Outside);
                put(under, &solid(colour, cover), over);
            }
        }
    }
}

/// Put `s` with what is `under` it. Both are times how solid they are.
fn put(under: &mut [u8], s: &[u8], blend: Blend) {
    let solid = |v: &[u8]| v.get(3).map_or(0, |a| u32::from(*a));
    let (sa, ua) = (solid(s), solid(under));
    let part = |p: Part, other: u32| match p {
        Part::None => 0,
        Part::All => 255,
        Part::Inside => other,
        Part::Outside => 255 - other,
    };
    for (u, s) in under.iter_mut().zip(s) {
        let (a, b) = (u32::from(*s), u32::from(*u));
        let sum = match blend {
            Blend::Parts(own, below) => a * part(own, ua) + b * part(below, sa),
            Blend::Screen => (a + b) * 255 - a * b,
            Blend::Multiply => a * b + a * (255 - ua) + b * (255 - sa),
        };
        *u = ((sum + 127) / 255).min(255) as u8;
    }
}
