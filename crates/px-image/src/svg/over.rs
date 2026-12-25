//! What is drawn by way of something else: masks, clips, patterns and pictures.
//!
//! All of them draw with the renderer itself, onto a layer or a mask of their own, and
//! within its bounds. A picture is one that the document holds (`data:`): nothing is ever
//! loaded, and no document is drawn inside another.

use super::doc::El;
use super::fixed::Q;
use super::geom::{Mat, P, p};
use super::paint::{Layer, div255};
use super::path::flatten;
use super::raster::Edges;
use super::render::{
    Aim, Box4, Env, MAX_EDGES, MAX_LAYER_DEPTH, MAX_SHAPE_POINTS, Renderer, Src, bbox, geometry,
    is_shape, view_box, viewport_transform,
};
use super::style::{self, Clip, Style};
use super::values::{parse_fraction, parse_length, parse_transform};
use crate::{DecodeError, Format, Limits};
use std::rc::Rc;

/// The longest side of the picture that a pattern is made of.
const MAX_TILE: i64 = 2048;
/// The most pictures that are read for one document.
const MAX_PICTURES: usize = 64;

/// Pixels that are put through a matrix.
#[derive(Debug)]
pub struct Tile {
    pub layer: Rc<Layer>,
    pub h: usize,
    /// From the middle of a pixel to a place in the tile.
    pub inv: Mat,
    /// It goes on on all sides; otherwise its edge does.
    pub repeats: bool,
}

impl Tile {
    /// The color at a pixel, multiplied by its alpha.
    pub fn at(&self, x: i64, y: i64) -> [u32; 4] {
        let at = self.inv.apply(p(
            Q(x * 65536 + 32768 + self.nudge()),
            Q(y * 65536 + 32768 + self.nudge()),
        ));
        // In 1/256 of a pixel, from the middle of the first.
        let (u, v) = ((at.x.0 - 32768) >> 8, (at.y.0 - 32768) >> 8);
        let (fx, fy) = (part(u), part(v));
        let (x0, y0) = (u >> 8, v >> 8);
        let one = |dx: i64, dy: i64| self.pixel(x0 + dx, y0 + dy);
        let mut out = [0u32; 4];
        for (tap, weight) in [
            ((0, 0), (256 - fx) * (256 - fy)),
            ((1, 0), fx * (256 - fy)),
            ((0, 1), (256 - fx) * fy),
            ((1, 1), fx * fy),
        ] {
            if weight == 0 {
                continue;
            }
            for (o, c) in out.iter_mut().zip(one(tap.0, tap.1)) {
                *o += u32::from(c) * weight;
            }
        }
        out.map(|c| (c + (1 << 15)) >> 16)
    }

    /// A matrix that was turned round is a hair off; what is meant to be on a pixel is to be
    /// on it.
    fn nudge(&self) -> i64 {
        16
    }

    fn pixel(&self, x: i64, y: i64) -> [u8; 4] {
        let side = |v: i64, n: usize| {
            let n = i64::try_from(n).unwrap_or(1).max(1);
            let v = if self.repeats {
                v.rem_euclid(n)
            } else {
                v.clamp(0, n - 1)
            };
            usize::try_from(v).unwrap_or(0)
        };
        let at = (side(y, self.h) * self.layer.w + side(x, self.layer.w)) * 4;
        let px = self.layer.px.get(at..).and_then(|r| r.first_chunk::<4>());
        px.copied().unwrap_or_default()
    }
}

/// The part of 256 that is over, none where it is next to none.
fn part(v: i64) -> u32 {
    match v.rem_euclid(256) {
        0..=2 => 0,
        n => u32::try_from(n).unwrap_or(0),
    }
}

/// `data:image/png;base64,...`, unpacked.
fn held(url: &str) -> Option<Vec<u8>> {
    let rest = url.trim().get(5..).filter(|_| {
        let head = url.trim().get(..5);
        head.is_some_and(|h| h.eq_ignore_ascii_case("data:"))
    })?;
    let (head, body) = rest.split_once(',')?;
    if !head.trim_end().to_ascii_lowercase().ends_with("base64") {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() / 4 * 3);
    let (mut bits, mut n) = (0u32, 0u32);
    for c in body.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(v)) & 0x00ff_ffff;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push(((bits >> n) & 255) as u8);
        }
    }
    Some(out)
}

/// `x`, `y`, `width` and `height`, as parts of a box or as lengths. What is not said is the
/// `usual`, in hundredths of the box or of the room.
pub fn region(el: &El, in_box: bool, bb: Option<Box4>, env: &Env, usual: [i64; 4]) -> Option<Box4> {
    let get = |name: &str, usual: i64, basis: Q| {
        match el.attr(name) {
            Some(v) if in_box => parse_fraction(v).map(|f| f * basis),
            Some(v) => parse_length(v).map(|l| l.resolve(basis)),
            None => None,
        }
        .unwrap_or(basis.scale(usual, 100))
    };
    let [x, y, w, h] = usual;
    let (ox, oy, bw, bh) = if in_box {
        bb?
    } else {
        (Q::ZERO, Q::ZERO, env.vp.0, env.vp.1)
    };
    let to = (
        ox + get("x", x, bw),
        oy + get("y", y, bh),
        get("width", w, bw),
        get("height", h, bh),
    );
    (to.2 > Q::ZERO && to.3 > Q::ZERO).then_some(to)
}

fn corners((x, y, w, h): Box4) -> [P; 4] {
    [p(x, y), p(x + w, y), p(x + w, y + h), p(x, y + h)]
}

/// Whether a `<mask>` goes by how much is there and not by how light it is.
fn by_alpha(el: &El) -> bool {
    let said = el.attr("mask-type").map(str::to_string).or_else(|| {
        let all = super::css::parse_decls(el.attr("style")?);
        all.into_iter()
            .rfind(|(n, _)| n == "mask-type")
            .map(|d| d.1)
    });
    said.is_some_and(|v| v.trim() == "alpha")
}

impl<'a> Renderer<'a> {
    /// The box around what an element draws, without its lines, in its own space.
    pub fn extent(&mut self, id: u32, el: &El, env: &Env) -> Result<Option<Box4>, DecodeError> {
        if is_shape(&el.name) {
            let segs = geometry(&el.name, el, env);
            return Ok(bbox(&flatten(
                &segs,
                env.ctm.max_scale(),
                MAX_SHAPE_POINTS,
            )?));
        }
        let Some(inv) = env.ctm.invert() else {
            return Ok(None);
        };
        let was = std::mem::replace(&mut self.aim, Aim::Size { inv, seen: None });
        let drawn = self.draw(id, el, env, &mut Layer::nothing());
        let now = std::mem::replace(&mut self.aim, was);
        drawn?;
        Ok(match now {
            Aim::Size { seen, .. } => seen.map(|(a, b)| (a.x, a.y, b.x - a.x, b.y - a.y)),
            _ => None,
        })
    }

    /// The coverage of the element's `clip-path`, if it names a usable one.
    pub fn clip_mask(
        &mut self,
        id: u32,
        el: &El,
        st: &Style,
        env: &Env,
    ) -> Result<Option<Vec<u8>>, DecodeError> {
        let mut named = match &st.clip_path {
            Some(Clip::Named(id)) => id.clone(),
            Some(Clip::Polygon { even_odd, points }) => {
                return self.polygon_mask(el, (*even_odd, points), env);
            }
            None => return Ok(None),
        };
        let doc = self.doc;
        let mut all: Option<Vec<u8>> = None;
        // A `<clipPath>` may have one itself, which cuts it.
        for _ in 0..MAX_LAYER_DEPTH {
            let Some((at, cp)) = doc
                .by_id(&named)
                .and_then(|i| Some((i, doc.get(i)?)))
                .filter(|(_, e)| e.name == "clipPath")
            else {
                break;
            };
            let mut inner = env.clone();
            if cp.attr("clipPathUnits") == Some("objectBoundingBox") {
                let Some((x, y, w, h)) = self.extent(id, el, env)? else {
                    break;
                };
                inner.ctm = env.ctm.mul(&Mat::translate(x, y)).mul(&Mat::scaling(w, h));
                inner.vp = (Q::ONE, Q::ONE);
            }
            if let Some(t) = cp.attr("transform").and_then(parse_transform) {
                inner.ctm = inner.ctm.mul(&t);
            }
            inner.style = self.style_there(at, st.color);
            let mask = self.shut()?;
            let was = std::mem::replace(&mut self.aim, Aim::Cut(mask));
            let mut drawn = Ok(());
            for &kid in &cp.kids {
                let shows = doc.get(kid).is_some_and(|k| {
                    is_shape(&k.name) || matches!(k.name.as_str(), "use" | "text")
                });
                if shows && drawn.is_ok() {
                    drawn = self.element(kid, &inner, &mut Layer::nothing());
                }
            }
            let Aim::Cut(mask) = std::mem::replace(&mut self.aim, was) else {
                return Ok(None);
            };
            drawn?;
            if let Some(all) = &mut all {
                times(all, &mask);
                self.budget.release(mask.len());
            } else {
                all = Some(mask);
            }
            match inner.style.clip_path {
                Some(Clip::Named(next)) if next != named => named = next,
                _ => break,
            }
        }
        Ok(all)
    }

    /// How much of the element its `mask` lets through, if it names a usable one.
    pub fn mask_of(
        &mut self,
        id: u32,
        el: &El,
        st: &Style,
        env: &Env,
    ) -> Result<Option<Vec<u8>>, DecodeError> {
        let doc = self.doc;
        let Some((at, m)) = st
            .mask
            .as_deref()
            .and_then(|n| doc.by_id(n))
            .and_then(|i| Some((i, doc.get(i)?)))
            .filter(|(_, e)| e.name == "mask")
        else {
            return Ok(None);
        };
        let in_box = m.attr("maskUnits") != Some("userSpaceOnUse");
        let parts = m.attr("maskContentUnits") == Some("objectBoundingBox");
        let bb = if in_box || parts {
            self.extent(id, el, env)?
        } else {
            None
        };
        let Some(room) = region(m, in_box, bb, env, [-10, -10, 120, 120]) else {
            return Ok(None);
        };
        let mut inner = env.clone();
        if parts {
            let Some((x, y, w, h)) = bb else {
                return Ok(None);
            };
            inner.ctm = env.ctm.mul(&Mat::translate(x, y)).mul(&Mat::scaling(w, h));
            inner.vp = (Q::ONE, Q::ONE);
        }
        inner.style = self.style_there(at, st.color);
        let mut layer = self.fresh()?;
        self.layers += 1;
        let drawn = self.children(at, &inner, &mut layer);
        self.layers -= 1;
        drawn?;
        let mut mask = self.shut()?;
        let mut edges = Edges::new(MAX_EDGES);
        edges.add_poly(&corners(room), &env.ctm, false)?;
        self.cover(&mut edges, false, &mut mask)?;
        let alpha = by_alpha(m);
        for (d, s) in mask.iter_mut().zip(layer.px.as_chunks::<4>().0) {
            let [r, g, b, a] = s.map(u32::from);
            let lets = if alpha {
                a
            } else {
                (r * 13_926 + g * 46_884 + b * 4_726 + (1 << 15)) >> 16
            };
            *d = div255(u32::from(*d) * lets.min(255)) as u8;
        }
        self.budget.release(layer.bytes());
        Ok(Some(mask))
    }

    /// A `<pattern>`, made once at the size that it is drawn at.
    pub fn pattern(
        &mut self,
        name: &str,
        st: &Style,
        bb: Option<Box4>,
        env: &Env,
    ) -> Result<Option<Src>, DecodeError> {
        let doc = self.doc;
        if self.layers >= MAX_LAYER_DEPTH {
            return Ok(None);
        }
        // What one does not say it has from the one it names.
        let mut chain: Vec<u32> = Vec::new();
        let mut cur = doc.by_id(name);
        while let Some(at) = cur
            && chain.len() < 8
            && !chain.contains(&at)
            && let Some(e) = doc.get(at)
            && e.name == "pattern"
        {
            chain.push(at);
            cur = e
                .attr("href")
                .and_then(|h| h.trim().strip_prefix('#'))
                .and_then(|i| doc.by_id(i));
        }
        let of = |f: &dyn Fn(&El) -> bool| {
            let all = chain.iter().filter_map(|c| Some((*c, doc.get(*c)?)));
            all.into_iter().find(|(_, e)| f(e))
        };
        let attr = |n: &str| of(&|e| e.attr(n).is_some()).and_then(|(_, e)| e.attr(n));
        let Some((from, _)) = of(&|e| !e.kids.is_empty()) else {
            return Ok(None);
        };
        // The four that say where, gathered from wherever they are said.
        let place = El {
            name: String::new(),
            attrs: ["x", "y", "width", "height"]
                .iter()
                .filter_map(|n| Some(((*n).to_string(), attr(n)?.to_string())))
                .collect(),
            text: String::new(),
            kids: Vec::new(),
            words: Vec::new(),
            parent: None,
            cascaded: None,
        };
        let in_box = attr("patternUnits") != Some("userSpaceOnUse");
        let Some((tx, ty, tw, th)) = region(&place, in_box, bb, env, [0, 0, 0, 0]) else {
            return Ok(None);
        };
        let mut to = env.ctm;
        if let Some(t) = attr("patternTransform").and_then(parse_transform) {
            to = to.mul(&t);
        }
        let side = |size: Q, a: Q, b: Q| (size * Q::hypot(a, b)).round().clamp(1, MAX_TILE);
        let (w, h) = (side(tw, to.a, to.b), side(th, to.c, to.d));
        let Some(back) = to.invert() else {
            return Ok(None);
        };
        let grow = Mat::scaling(Q::int(w) / tw, Q::int(h) / th);
        let start = Mat::translate(-tx, -ty);
        let mut inner = Env {
            // What is in it begins where the tile does.
            ctm: grow,
            vp: env.vp,
            style: self.style_there(from, st.color),
            use_depth: env.use_depth,
        };
        let holder = of(&|e| view_box(e).is_some()).and_then(|(_, e)| view_box(e));
        if let Some(vb) = holder {
            inner.ctm = grow.mul(&viewport_transform(vb, attr("preserveAspectRatio"), tw, th));
            inner.vp = (vb.2, vb.3);
        } else if attr("patternContentUnits") == Some("objectBoundingBox") {
            let Some((_, _, w, h)) = bb else {
                return Ok(None);
            };
            inner.ctm = grow.mul(&Mat::scaling(w, h));
            inner.vp = (Q::ONE, Q::ONE);
        }
        let whole = (self.w, self.h);
        (self.w, self.h) = (w as usize, h as usize);
        let mut layer = self.fresh()?;
        self.layers += 1;
        let port = std::mem::replace(&mut self.port, super::render::ALL);
        let drawn = self.children(from, &inner, &mut layer);
        self.port = port;
        self.layers -= 1;
        let h = self.h;
        (self.w, self.h) = whole;
        drawn?;
        Ok(Some(Src::Tile(Box::new(Tile {
            layer: Rc::new(layer),
            h,
            inv: grow.mul(&start).mul(&back),
            repeats: true,
        }))))
    }

    /// An `<image>` whose picture the document holds.
    pub fn picture(
        &mut self,
        id: u32,
        el: &El,
        env: &Env,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        if !env.style.visible {
            return Ok(());
        }
        let Some((pixels, ph)) = self.pixels(id, el)? else {
            return Ok(());
        };
        let (iw, ih) = (Q::int(pixels.w as i64), Q::int(ph as i64));
        let (x, y) = (env.len(el, "x", env.vp.0), env.len(el, "y", env.vp.1));
        let (w, h) = match (
            env.length(el, "width", env.vp.0),
            env.length(el, "height", env.vp.1),
        ) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ih / iw),
            (None, Some(h)) => (h * iw / ih, h),
            (None, None) => (iw, ih),
        };
        if w <= Q::ZERO || h <= Q::ZERO {
            return Ok(());
        }
        let fit = viewport_transform(
            (Q::ZERO, Q::ZERO, iw, ih),
            el.attr("preserveAspectRatio"),
            w,
            h,
        );
        let fit = Mat::translate(x, y).mul(&fit);
        // What shows of it: what is both in its room and in the picture.
        let (a, b) = (fit.apply(p(Q::ZERO, Q::ZERO)), fit.apply(p(iw, ih)));
        let most = |a: Q, b: Q| if a > b { a } else { b };
        let least = |a: Q, b: Q| if a < b { a } else { b };
        let (left, top) = (most(a.x, x), most(a.y, y));
        let shows = (left, top, least(b.x, x + w) - left, least(b.y, y + h) - top);
        let to = env.ctm.mul(&fit);
        if let Aim::Size { .. } = self.aim {
            self.saw(&corners(shows), &env.ctm);
            return Ok(());
        }
        // Many pixels for one are put together first.
        let many = |a: Q, b: Q| {
            let one = Q::hypot(a, b).0.max(1);
            usize::try_from((65536 / one).clamp(1, 256)).unwrap_or(1)
        };
        let (nx, ny) = (many(to.a, to.b), many(to.c, to.d));
        let (pixels, ph, own) = if nx > 1 || ny > 1 {
            let (few, tall) = pixels.smaller(ph, (nx, ny), &mut self.budget)?;
            let own = few.bytes();
            (few, tall, own)
        } else {
            (pixels, ph, 0)
        };
        let of = |n: usize| Q::int(n as i64);
        let back = Mat::scaling(of(nx), of(ny));
        let Some(inv) = to.mul(&back).invert() else {
            return Ok(());
        };
        let mut edges = Edges::new(MAX_EDGES);
        edges.add_poly(&corners(shows), &env.ctm, false)?;
        let tile = Src::Tile(Box::new(Tile {
            layer: pixels,
            h: ph,
            inv,
            repeats: false,
        }));
        let drawn = self.fill_edges(&mut edges, false, &tile, Q::ONE, layer);
        self.budget.release(own);
        drawn
    }

    /// The pixels of an `<image>`, read once.
    fn pixels(&mut self, id: u32, el: &El) -> Result<Option<(Rc<Layer>, usize)>, DecodeError> {
        if let Some(had) = self.pictures.get(&id) {
            return Ok(had.clone());
        }
        let limits = Limits {
            max_frames: 1,
            ..self.budget.limits
        };
        let read = || {
            let data = held(el.attr("href")?)?;
            if crate::sniff(&data).is_none_or(|f| f == Format::Svg) {
                return None;
            }
            crate::decode(&data, &limits).ok()
        };
        let made = if self.pictures.len() < MAX_PICTURES {
            read()
        } else {
            None
        };
        let made = match made.as_ref().and_then(|d| d.first_image()) {
            Some(i) => {
                self.budget.charge(i.rgba.len())?;
                let layer = Layer::premultiplied(i.width as usize, &i.rgba);
                Some((Rc::new(layer), i.height as usize))
            }
            None => None,
        };
        self.pictures.insert(id, made.clone());
        Ok(made)
    }

    /// The coverage of a `polygon()` on a shape. One on a group is not looked at.
    fn polygon_mask(
        &mut self,
        el: &El,
        (even_odd, points): (bool, &[[super::values::Len; 2]]),
        env: &Env,
    ) -> Result<Option<Vec<u8>>, DecodeError> {
        let scale = env.ctm.max_scale();
        let of = flatten(&geometry(&el.name, el, env), scale, MAX_SHAPE_POINTS)?;
        let Some((x, y, w, h)) = bbox(&of) else {
            return Ok(None);
        };
        // The reference box is the one around the stroke (CSS Masking 1 section 5.1).
        let st = &env.style;
        let wide = match st.stroke {
            style::Paint::None => Q::ZERO,
            _ => st.stroke_width.resolve(super::render::diag(env.vp)),
        };
        let (x, y, w, h) = (x - wide.half(), y - wide.half(), w + wide, h + wide);
        let corner = |[a, b]: &[super::values::Len; 2]| P {
            x: x + a.resolve(w),
            y: y + b.resolve(h),
        };
        let corners: Vec<P> = points.iter().map(corner).collect();
        let mut edges = Edges::new(MAX_EDGES);
        edges.add_poly(&corners, &env.ctm, false)?;
        let mut mask = self.shut()?;
        self.cover(&mut edges, even_odd, &mut mask)?;
        Ok(Some(mask))
    }

    /// What of an element with an opacity, a clip or a mask is seen, all in all.
    pub fn seen_of(
        &mut self,
        id: u32,
        el: &El,
        st: &Style,
        env: &Env,
        sub: &mut Layer,
    ) -> Result<(), DecodeError> {
        if let Some(filter) = &st.filter {
            self.filtered(id, el, filter, env, sub)?;
        }
        for mask in [
            self.clip_mask(id, el, st, env)?,
            self.mask_of(id, el, st, env)?,
        ]
        .into_iter()
        .flatten()
        {
            sub.mask(&mask);
            self.budget.release(mask.len());
        }
        Ok(())
    }

    /// Points that are drawn, for whoever asks how large something is.
    pub fn saw(&mut self, pts: &[P], ctm: &Mat) {
        let Aim::Size { inv, seen } = &mut self.aim else {
            return;
        };
        let to = inv.mul(ctm);
        for at in pts.iter().map(|at| to.apply(*at)) {
            let (a, b) = seen.get_or_insert((at, at));
            (a.x, a.y) = (Q(a.x.0.min(at.x.0)), Q(a.y.0.min(at.y.0)));
            (b.x, b.y) = (Q(b.x.0.max(at.x.0)), Q(b.y.0.max(at.y.0)));
        }
    }
}

/// Multiply one mask by another.
fn times(all: &mut [u8], by: &[u8]) {
    for (d, m) in all.iter_mut().zip(by) {
        *d = div255(u32::from(*d) * u32::from(*m)) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_document_holds_is_a_picture() {
        assert_eq!(
            held("data:image/png;base64,iVBO Rw=="),
            Some(vec![0x89, b'P', b'N', b'G'])
        );
        assert_eq!(held("DATA:;BASE64,QQ"), Some(vec![b'A']));
        for no in [
            "https://a.example/a.png",
            "data:image/png,abc",
            "data:",
            "a",
            "",
            "data:x;base64,?",
        ] {
            assert_eq!(held(no), None, "{no}");
        }
    }
}
