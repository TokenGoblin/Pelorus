//! Walking the document and drawing it.
//!
//! The walk is recursive, but its depth is bounded: element nesting is capped
//! at parse time ([`super::doc::MAX_DEPTH`]) and `<use>` chains at
//! [`MAX_USE_DEPTH`]. Everything that can multiply work is counted: element
//! visits (a `<use>` bomb stops here), flattened points, edges, and the
//! rasterizer's edge-sample count. Passing any bound fails the whole render.
//!
//! Never done, whatever the document says: scripts, event attributes, loading an `<image>`,
//! `<foreignObject>`, `<animate>`, external `href`s and `url()`s,
//! `@import`. Those elements are simply not rendered.

use super::css::Rule;
use super::doc::{Doc, El};
use super::fixed::Q;
use super::geom::{Mat, P, p};
use super::over::Tile;
use super::paint::{Gradient, Kind, Layer, Spread};
use super::path::{Poly, Seg, ellipse_segs, flatten, parse_path, rect_segs};
use super::raster::{Edges, fill};
use super::stroke::{StrokeStyle, dash, stroke};
use super::style::{self, Paint, Style, numbers};
use super::text::{self, Letters};
use super::values::{Color, number_list, parse_fraction, parse_length, parse_transform};
use crate::DecodeError;
use crate::limits::Budget;
use std::collections::BTreeMap;
use std::rc::Rc;

const MAX_VISITS: u32 = 200_000;
const MAX_WORK: u64 = 600_000_000;
pub const MAX_EDGES: usize = 2_000_000;
pub const MAX_SHAPE_POINTS: usize = 400_000;
const MAX_TOTAL_POINTS: usize = 4_000_000;
pub const MAX_LAYER_DEPTH: usize = 4;
pub const MAX_USE_DEPTH: u32 = 12;

/// `1 / sqrt(2)` in Q16.
const FRAC_1_SQRT_2: Q = Q(46_341);

pub type Vp = (Q, Q);

/// A viewBox: `(min_x, min_y, width, height)`.
pub type ViewBox = Box4;

/// `(x, y, width, height)`.
pub type Box4 = (Q, Q, Q, Q);

pub fn view_box(el: &El) -> Option<ViewBox> {
    match numbers(el.attr("viewBox")).as_slice() {
        [x, y, w, h, ..] if w.0 > 0 && h.0 > 0 => Some((*x, *y, *w, *h)),
        _ => None,
    }
}

/// The viewBox-to-viewport transform of SVG 1.1 section 7.8.
pub fn viewport_transform(vb: ViewBox, par: Option<&str>, vw: Q, vh: Q) -> Mat {
    let (minx, miny, bw, bh) = vb;
    let mut align = "xMidYMid";
    let mut slice = false;
    for tok in par.unwrap_or("").split_whitespace() {
        match tok {
            "defer" | "meet" => {}
            "slice" => slice = true,
            t => align = t,
        }
    }
    let (sx, sy) = (vw / bw, vh / bh);
    let to_vb = Mat::translate(-minx, -miny);
    if align == "none" {
        return Mat::scaling(sx, sy).mul(&to_vb);
    }
    let s = if (sx < sy) != slice { sx } else { sy };
    let frac = |c: &str| match c {
        "Min" => Q::ZERO,
        "Max" => Q::ONE,
        _ => Q::ONE.half(),
    };
    let (ax, ay) = (
        align.get(1..4).unwrap_or("Mid"),
        align.get(5..8).unwrap_or("Mid"),
    );
    let tx = frac(ax) * (vw - (bw * s));
    let ty = frac(ay) * (vh - (bh * s));
    Mat::translate(tx, ty).mul(&Mat::scaling(s, s)).mul(&to_vb)
}

pub fn is_shape(kind: &str) -> bool {
    matches!(
        kind,
        "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path"
    )
}

impl Env {
    /// A length of `el`, whose style this is.
    pub fn length(&self, el: &El, name: &str, basis: Q) -> Option<Q> {
        self.style.own.length(el, name, basis)
    }

    /// The same, none if nothing says it.
    pub fn len(&self, el: &El, name: &str, basis: Q) -> Q {
        self.length(el, name, basis).unwrap_or(Q::ZERO)
    }
}

pub fn diag(vp: Vp) -> Q {
    Q::hypot(vp.0, vp.1) * FRAC_1_SQRT_2
}

pub fn geometry(kind: &str, el: &El, env: &Env) -> Vec<Seg> {
    let (bx, by, br) = (env.vp.0, env.vp.1, diag(env.vp));
    match kind {
        "rect" => {
            let (w, h) = (env.len(el, "width", bx), env.len(el, "height", by));
            if w.0 <= 0 || h.0 <= 0 {
                return Vec::new();
            }
            let (rx, ry) = match (env.length(el, "rx", bx), env.length(el, "ry", by)) {
                (Some(a), Some(b)) => (a, b),
                (Some(a), None) => (a, a),
                (None, Some(b)) => (b, b),
                (None, None) => (Q::ZERO, Q::ZERO),
            };
            let rx = if rx > w.half() { w.half() } else { rx };
            let ry = if ry > h.half() { h.half() } else { ry };
            rect_segs(env.len(el, "x", bx), env.len(el, "y", by), w, h, rx, ry)
        }
        "circle" => {
            let r = env.len(el, "r", br);
            if r.0 <= 0 {
                return Vec::new();
            }
            ellipse_segs(env.len(el, "cx", bx), env.len(el, "cy", by), r, r)
        }
        "ellipse" => {
            let (rx, ry) = match (env.length(el, "rx", bx), env.length(el, "ry", by)) {
                (Some(a), Some(b)) => (a, b),
                (Some(a), None) => (a, a),
                (None, Some(b)) => (b, b),
                (None, None) => return Vec::new(),
            };
            if rx.0 <= 0 || ry.0 <= 0 {
                return Vec::new();
            }
            ellipse_segs(env.len(el, "cx", bx), env.len(el, "cy", by), rx, ry)
        }
        "line" => vec![
            Seg::M(p(env.len(el, "x1", bx), env.len(el, "y1", by))),
            Seg::L(p(env.len(el, "x2", bx), env.len(el, "y2", by))),
        ],
        "polyline" | "polygon" => {
            let nums = number_list(el.attr("points").unwrap_or(""));
            let mut segs: Vec<Seg> = Vec::new();
            for [x, y] in nums.as_chunks::<2>().0 {
                let pt = p(*x, *y);
                segs.push(if segs.is_empty() {
                    Seg::M(pt)
                } else {
                    Seg::L(pt)
                });
            }
            if segs.len() < 2 {
                return Vec::new();
            }
            if kind == "polygon" {
                segs.push(Seg::Z);
            }
            segs
        }
        "path" => parse_path(env.style.own.path.as_deref().or(el.attr("d")).unwrap_or("")),
        _ => Vec::new(),
    }
}

pub fn bbox(polys: &[Poly]) -> Option<Box4> {
    let mut it = polys.iter().flat_map(|q| q.pts.iter());
    let first = it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x, first.y);
    for pt in it {
        x0 = if pt.x < x0 { pt.x } else { x0 };
        y0 = if pt.y < y0 { pt.y } else { y0 };
        x1 = if pt.x > x1 { pt.x } else { x1 };
        y1 = if pt.y > y1 { pt.y } else { y1 };
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

pub fn to255(q: Q) -> u32 {
    (q * Q::int(255)).round().clamp(0, 255) as u32
}

pub enum Src {
    Solid([u8; 4]),
    Grad(Box<Gradient>),
    Tile(Box<Tile>),
}

/// What the walk is for.
pub enum Aim {
    /// To draw.
    Draw,
    /// To know how large it is, in the space that `inv` leads to: the box around it.
    Size { inv: Mat, seen: Option<(P, P)> },
    /// To cut something else out: what shapes cover, whatever their colors.
    Cut(Vec<u8>),
}

#[derive(Clone)]
pub struct Env {
    pub ctm: Mat,
    pub vp: Vp,
    pub style: Style,
    pub use_depth: u32,
}

pub struct Renderer<'a> {
    pub doc: &'a Doc,
    pub rules: &'a [Rule],
    pub budget: Budget,
    work: u64,
    visits: u32,
    points: usize,
    pub layers: usize,
    /// The markers that are being drawn, one in the other.
    pub drawn_in: Vec<u32>,
    pub w: usize,
    pub h: usize,
    pub aim: Aim,
    /// What may be drawn on, in pixels: the box of an `<svg>` in another, of a `<symbol>` or
    /// of a `<marker>` cuts what is in it off. From where to where, across and down.
    pub port: Port,
    /// The pictures that have been read, by their elements, and how high they are.
    pub pictures: BTreeMap<u32, Option<(Rc<Layer>, usize)>>,
    letters: Option<&'a dyn Letters>,
}

/// See [`Renderer::port`].
pub type Port = [(i64, i64); 2];

/// Nothing is cut off.
pub const ALL: Port = [(i64::MIN, i64::MAX); 2];

impl<'a> Renderer<'a> {
    pub fn new(
        doc: &'a Doc,
        rules: &'a [Rule],
        budget: Budget,
        w: usize,
        h: usize,
        letters: Option<&'a dyn Letters>,
    ) -> Self {
        Renderer {
            doc,
            rules,
            budget,
            work: 0,
            visits: 0,
            points: 0,
            layers: 0,
            drawn_in: Vec::new(),
            w,
            h,
            aim: Aim::Draw,
            port: ALL,
            pictures: BTreeMap::new(),
            letters,
        }
    }

    /// Render the whole document onto a fresh canvas. `view` is the root
    /// viewBox (or the intrinsic size when the document has none).
    pub fn render(&mut self, view: ViewBox, color: [u8; 4]) -> Result<Layer, DecodeError> {
        let mut layer = Layer::new(self.w, self.h, &mut self.budget)?;
        let Some(root) = self.doc.get(0) else {
            return Ok(layer);
        };
        let ctm = viewport_transform(
            view,
            root.attr("preserveAspectRatio"),
            Q::int(self.w as i64),
            Q::int(self.h as i64),
        );
        let style = style::compute(self.doc, self.rules, 0, &Style::initial(color));
        if !style.display {
            return Ok(layer);
        }
        let ground = match style.ground {
            Some(Color::Rgba(c)) => Some(c),
            Some(Color::Current) => Some(style.color),
            None => None,
        };
        if let Some([r, g, b, a]) = ground.filter(|c| c[3] > 0) {
            let part = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
            let own = [part(r), part(g), part(b), a];
            layer.px.as_chunks_mut::<4>().0.fill(own);
        }
        let env = Env {
            ctm,
            vp: (view.2, view.3),
            style,
            use_depth: 0,
        };
        self.children(0, &env, &mut layer)?;
        Ok(layer)
    }

    /// A layer as large as what is drawn on. Each one costs, and many are too many.
    pub fn fresh(&mut self) -> Result<Layer, DecodeError> {
        self.pay()?;
        Layer::new(self.w, self.h, &mut self.budget)
    }

    /// A mask as large as what is drawn on, that lets nothing through.
    pub fn shut(&mut self) -> Result<Vec<u8>, DecodeError> {
        self.pay()?;
        self.budget.zeroed(self.w * self.h)
    }

    fn pay(&mut self) -> Result<(), DecodeError> {
        self.pay_for(self.w * self.h)
    }

    /// Count work that is about to be done.
    pub fn pay_for(&mut self, n: usize) -> Result<(), DecodeError> {
        self.work = self.work.saturating_add(n as u64);
        if self.work > MAX_WORK {
            return Err(DecodeError::LimitExceeded("svg layers"));
        }
        Ok(())
    }

    pub fn children(&mut self, id: u32, env: &Env, layer: &mut Layer) -> Result<(), DecodeError> {
        let doc = self.doc;
        let Some(el) = doc.get(id) else { return Ok(()) };
        for &kid in &el.kids {
            self.element(kid, env, layer)?;
        }
        Ok(())
    }

    pub fn element(&mut self, id: u32, env: &Env, layer: &mut Layer) -> Result<(), DecodeError> {
        self.visits += 1;
        if self.visits > MAX_VISITS {
            return Err(DecodeError::LimitExceeded("svg element visits"));
        }
        let doc = self.doc;
        let Some(el) = doc.get(id) else { return Ok(()) };
        let kind = el.name.as_str();
        if !(is_shape(kind)
            || matches!(
                kind,
                "g" | "a" | "switch" | "svg" | "use" | "text" | "image"
            ))
        {
            return Ok(());
        }
        let style = style::compute(doc, self.rules, id, &env.style);
        if !style.display {
            return Ok(());
        }
        let mut inner = Env {
            ctm: env.ctm,
            vp: env.vp,
            style: style.clone(),
            use_depth: env.use_depth,
        };
        let of = if style.own.needs_shape() {
            let line = match style.stroke {
                Paint::None => Q::ZERO,
                _ => style.stroke_width.resolve(diag(env.vp)),
            };
            let of = self.extent(id, el, &inner)?;
            of.map(|of| style.own.reaches(of, line))
        } else {
            Some((Q::ZERO, Q::ZERO, env.vp.0, env.vp.1))
        };
        if let Some(m) = of.and_then(|of| style.own.place(el, of)) {
            inner.ctm = env.ctm.mul(&m);
        }
        let layered = (style.opacity < Q::ONE
            || style.filter.is_some()
            || style.clip_path.is_some()
            || style.mask.is_some())
            && self.layers < MAX_LAYER_DEPTH
            && matches!(self.aim, Aim::Draw);
        if !layered {
            return self.draw(id, el, &inner, layer);
        }
        let mut sub = self.fresh()?;
        self.layers += 1;
        let drawn = self.draw(id, el, &inner, &mut sub);
        self.layers -= 1;
        let result = drawn.and_then(|()| {
            self.seen_of(id, el, &style, &inner, &mut sub)?;
            layer.over(&sub, to255(style.opacity));
            Ok(())
        });
        self.budget.release(sub.bytes());
        result
    }

    pub fn draw(
        &mut self,
        id: u32,
        el: &El,
        env: &Env,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        let kind = el.name.as_str();
        match kind {
            "svg" => {
                let (x, y) = (env.len(el, "x", env.vp.0), env.len(el, "y", env.vp.1));
                let w = env.length(el, "width", env.vp.0).unwrap_or(env.vp.0);
                let h = env.length(el, "height", env.vp.1).unwrap_or(env.vp.1);
                let mut inner = env.clone();
                let mut m = Mat::translate(x, y);
                if let Some(vb) = view_box(el) {
                    m = m.mul(&viewport_transform(
                        vb,
                        el.attr("preserveAspectRatio"),
                        w,
                        h,
                    ));
                    inner.vp = (vb.2, vb.3);
                } else {
                    inner.vp = (w, h);
                }
                inner.ctm = env.ctm.mul(&m);
                self.inside((x, y, w, h), env, |r| r.children(id, &inner, layer))
            }
            "use" => self.use_element(id, el, env, layer),
            "text" => self.text(id, env, layer),
            "image" => self.picture(id, el, env, layer),
            k if is_shape(k) => {
                let segs = geometry(k, el, env);
                self.shape(&segs, env, layer)?;
                if super::marker::has_corners(k) && matches!(self.aim, Aim::Draw) {
                    self.markers(&segs, env, layer)?;
                }
                Ok(())
            }
            _ => self.children(id, env, layer),
        }
    }

    /// Draw what is in a box of its own, and nothing that reaches out of it, unless its style
    /// lets it. In whole pixels, so that nothing at its edge is lost; one that is turned lets
    /// through what is in the box around it.
    pub fn inside(
        &mut self,
        (x, y, w, h): Box4,
        env: &Env,
        draw: impl FnOnce(&mut Self) -> Result<(), DecodeError>,
    ) -> Result<(), DecodeError> {
        if !env.style.cuts {
            return draw(self);
        }
        let at = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
        let at = at.map(|(x, y)| env.ctm.apply(p(x, y)));
        let ends = |of: fn(&P) -> Q, (from, to): (i64, i64)| {
            let least = at.iter().map(|q| of(q).floor()).min().unwrap_or(0);
            let most = at.iter().map(|q| -(-of(q)).floor()).max().unwrap_or(0);
            (from.max(least), to.min(most))
        };
        let [across, down] = self.port;
        let port = [ends(|q| q.x, across), ends(|q| q.y, down)];
        let was = std::mem::replace(&mut self.port, port);
        let drawn = draw(self);
        self.port = was;
        drawn
    }

    fn use_element(
        &mut self,
        id: u32,
        el: &El,
        env: &Env,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        let doc = self.doc;
        let Some(target) = el
            .attr("href")
            .and_then(|h| h.trim().strip_prefix('#'))
            .and_then(|i| doc.by_id(i))
        else {
            return Ok(());
        };
        if env.use_depth >= MAX_USE_DEPTH {
            return Ok(());
        }
        // A use inside what it references would never end.
        let mut up = Some(id);
        while let Some(a) = up {
            if a == target {
                return Ok(());
            }
            up = doc.get(a).and_then(|e| e.parent);
        }
        let Some(tel) = doc.get(target) else {
            return Ok(());
        };
        let (x, y) = (env.len(el, "x", env.vp.0), env.len(el, "y", env.vp.1));
        let mut inner = env.clone();
        inner.ctm = env.ctm.mul(&Mat::translate(x, y));
        inner.use_depth += 1;
        if matches!(tel.name.as_str(), "symbol" | "svg") {
            let w = env.length(el, "width", env.vp.0).unwrap_or(env.vp.0);
            let h = env.length(el, "height", env.vp.1).unwrap_or(env.vp.1);
            inner.vp = (w, h);
            if let Some(vb) = view_box(tel) {
                inner.ctm = inner.ctm.mul(&viewport_transform(
                    vb,
                    tel.attr("preserveAspectRatio"),
                    w,
                    h,
                ));
                inner.vp = (vb.2, vb.3);
            }
            inner.style = style::compute(doc, self.rules, target, &env.style);
            if !inner.style.display {
                return Ok(());
            }
            let room = Env {
                style: inner.style.clone(),
                ..env.clone()
            };
            return self.inside((x, y, w, h), &room, |r| r.children(target, &inner, layer));
        }
        self.element(target, &inner, layer)
    }

    /// The words at `id`, as shapes.
    fn text(&mut self, id: u32, env: &Env, layer: &mut Layer) -> Result<(), DecodeError> {
        let Some(letters) = self.letters else {
            return Ok(());
        };
        let (doc, rules) = (self.doc, self.rules);
        let style_of = |id: u32, around: &Style| style::compute(doc, rules, id, around);
        for piece in text::set(
            text::pieces(doc, id, &env.style, env.vp, &style_of),
            letters,
        ) {
            let env = Env {
                style: piece.style,
                ..env.clone()
            };
            self.shape(&piece.segs, &env, layer)?;
        }
        Ok(())
    }

    fn shape(&mut self, segs: &[Seg], env: &Env, layer: &mut Layer) -> Result<(), DecodeError> {
        let st = &env.style;
        if !st.visible || segs.is_empty() {
            return Ok(());
        }
        let scale = env.ctm.max_scale();
        let polys = flatten(segs, scale, MAX_SHAPE_POINTS)?;
        self.points += polys.iter().map(|q| q.pts.len()).sum::<usize>();
        if self.points > MAX_TOTAL_POINTS {
            return Err(DecodeError::LimitExceeded("svg path points"));
        }
        if !matches!(self.aim, Aim::Draw) {
            return self.aside(&polys, env);
        }
        let bb = bbox(&polys);
        if st.stroke_first {
            self.line(&polys, bb, env, layer)?;
        }
        if let Some(src) = self.resolve(&st.fill, st, bb, env)? {
            let mut edges = Edges::new(MAX_EDGES);
            for poly in &polys {
                edges.add_poly(&poly.pts, &env.ctm, false)?;
            }
            self.fill_edges(&mut edges, st.fill_even_odd, &src, st.fill_opacity, layer)?;
            self.done_with(src);
        }
        if !st.stroke_first {
            self.line(&polys, bb, env, layer)?;
        }
        Ok(())
    }

    /// The line around a shape.
    fn line(
        &mut self,
        polys: &[Poly],
        bb: Option<Box4>,
        env: &Env,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        let st = &env.style;
        let width = st.stroke_width.resolve(diag(env.vp));
        if width.0 <= 0 {
            return Ok(());
        }
        let Some(src) = self.resolve(&st.stroke, st, bb, env)? else {
            return Ok(());
        };
        let (mut ctm, mut scale) = (env.ctm, env.ctm.max_scale());
        let moved: Vec<Poly>;
        let mut source = polys;
        if st.same_width {
            // It is drawn where the shape has come to.
            let to = |q: &Poly| Poly {
                pts: q.pts.iter().map(|p| ctm.apply(*p)).collect(),
                closed: q.closed,
            };
            moved = polys.iter().map(to).collect();
            source = &moved;
            (ctm, scale) = (Mat::scaling(Q::ONE, Q::ONE), Q::ONE);
        }
        let pattern = self.dash_pattern(st, env.vp);
        let dashed;
        if !pattern.is_empty() {
            let off = st.dash_offset.resolve(diag(env.vp));
            dashed = dash(source, &pattern, off)?;
            source = &dashed;
        }
        let ss = StrokeStyle {
            width,
            cap: st.cap,
            join: st.join,
            miter_limit: st.miter_limit,
        };
        let mut edges = Edges::new(MAX_EDGES);
        stroke(source, &ss, scale, &mut |pts| {
            edges.add_poly(pts, &ctm, true)
        })?;
        self.fill_edges(&mut edges, false, &src, st.stroke_opacity, layer)?;
        self.done_with(src);
        Ok(())
    }

    /// A pattern's picture takes room no longer.
    fn done_with(&mut self, src: Src) {
        if let Src::Tile(tile) = src {
            self.budget.release(tile.layer.bytes());
        }
    }

    /// A shape that is not to be drawn but measured, or cut out along.
    fn aside(&mut self, polys: &[Poly], env: &Env) -> Result<(), DecodeError> {
        for poly in polys {
            self.saw(&poly.pts, &env.ctm);
        }
        if let Aim::Cut(mask) = &mut self.aim {
            let mut mask = std::mem::take(mask);
            let mut edges = Edges::new(MAX_EDGES);
            for poly in polys {
                edges.add_poly(&poly.pts, &env.ctm, false)?;
            }
            self.cover(&mut edges, env.style.clip_even_odd, &mut mask)?;
            self.aim = Aim::Cut(mask);
        }
        Ok(())
    }

    fn dash_pattern(&self, st: &Style, vp: Vp) -> Vec<Q> {
        let mut v: Vec<Q> = st.dash.iter().map(|l| l.resolve(diag(vp))).collect();
        if v.is_empty() || v.iter().any(|q| q.0 < 0) || v.iter().all(|q| q.0 == 0) {
            return Vec::new();
        }
        if v.len() % 2 == 1 {
            let again = v.clone();
            v.extend(again);
        }
        v
    }

    pub fn fill_edges(
        &mut self,
        edges: &mut Edges,
        even_odd: bool,
        src: &Src,
        opacity: Q,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        let alpha = to255(opacity);
        if alpha == 0 {
            return Ok(());
        }
        let [(left, right), (top, bottom)] = self.port;
        fill(
            edges,
            even_odd,
            self.w,
            self.h,
            &mut self.work,
            MAX_WORK,
            |y, x0, cov| {
                let (row, from) = (y as i64, x0 as i64);
                if row < top || row >= bottom {
                    return;
                }
                let skip = (left.max(from) - from) as usize;
                let end = (right.min(from + cov.len() as i64) - from).max(0) as usize;
                let (x0, Some(cov)) = (x0 + skip, cov.get(skip..end)) else {
                    return;
                };
                match src {
                    Src::Solid(c) => layer.paint_solid(y, x0, cov, *c, alpha),
                    Src::Grad(g) => layer.paint_gradient(y, x0, cov, g, alpha),
                    Src::Tile(t) => layer.paint_tile(y, x0, cov, t, alpha),
                }
            },
        )
    }

    fn resolve(
        &mut self,
        paint: &Paint,
        st: &Style,
        bb: Option<Box4>,
        env: &Env,
    ) -> Result<Option<Src>, DecodeError> {
        let color = |c: &Color| match c {
            Color::Rgba(v) => Src::Solid(*v),
            Color::Current => Src::Solid(st.color),
        };
        Ok(match paint {
            Paint::None => None,
            Paint::Color(c) => Some(color(c)),
            Paint::Url(id, fallback) => match self.gradient(id, st, bb, env) {
                Some(src) => Some(src),
                None => self.pattern(id, st, bb, env)?.or(match fallback {
                    Some(Some(c)) => Some(color(c)),
                    _ => None,
                }),
            },
        })
    }

    fn gradient(&self, id: &str, st: &Style, bb: Option<Box4>, env: &Env) -> Option<Src> {
        let doc = self.doc;
        let mut chain: Vec<u32> = Vec::new();
        let mut cur = doc.by_id(id)?;
        for _ in 0..8 {
            let el = doc.get(cur)?;
            if !matches!(el.name.as_str(), "linearGradient" | "radialGradient") {
                break;
            }
            chain.push(cur);
            match el
                .attr("href")
                .and_then(|h| h.trim().strip_prefix('#'))
                .and_then(|i| doc.by_id(i))
            {
                Some(next) if !chain.contains(&next) => cur = next,
                _ => break,
            }
        }
        let first = doc.get(*chain.first()?)?;
        let attr = |n: &str| {
            chain
                .iter()
                .filter_map(|c| doc.get(*c))
                .find_map(|e| e.attr(n))
        };
        // Stops come from the first gradient in the chain that has any.
        let mut stops: Vec<(Q, [u8; 4])> = Vec::new();
        for c in &chain {
            let el = doc.get(*c)?;
            for &k in &el.kids {
                let Some(kel) = doc.get(k).filter(|e| e.name == "stop") else {
                    continue;
                };
                let s = style::compute(doc, self.rules, k, &Style::initial(st.color));
                let mut off = kel
                    .attr("offset")
                    .and_then(parse_fraction)
                    .unwrap_or(Q::ZERO);
                off = if off < Q::ZERO {
                    Q::ZERO
                } else if off > Q::ONE {
                    Q::ONE
                } else {
                    off
                };
                if let Some((prev, _)) = stops.last()
                    && off < *prev
                {
                    off = *prev;
                }
                let mut rgba = match s.stop_color {
                    Color::Rgba(v) => v,
                    Color::Current => st.color,
                };
                rgba[3] = (to255(s.stop_opacity) * u32::from(rgba[3]) / 255) as u8;
                stops.push((off, rgba));
                if stops.len() >= 256 {
                    break;
                }
            }
            if !stops.is_empty() {
                break;
            }
        }
        match stops.as_slice() {
            [] => return None,
            [(_, c)] => return Some(Src::Solid(*c)),
            _ => {}
        }
        let bbox_units = attr("gradientUnits") != Some("userSpaceOnUse");
        let mut m = env.ctm;
        if bbox_units {
            let (x, y, w, h) = bb?;
            if w.0 <= 0 || h.0 <= 0 {
                return None;
            }
            m = m.mul(&Mat::translate(x, y)).mul(&Mat::scaling(w, h));
        }
        if let Some(t) = attr("gradientTransform").and_then(parse_transform) {
            m = m.mul(&t);
        }
        let inv = m.invert()?;
        let get = |name: &str, default_pct: i64, basis: Q| -> Q {
            let l = attr(name).and_then(parse_length);
            match (l, bbox_units) {
                (Some(l), true) => {
                    if l.pct {
                        l.v.scale(1, 100)
                    } else {
                        l.v
                    }
                }
                (Some(l), false) => l.resolve(basis),
                (None, true) => Q::int(default_pct).scale(1, 100),
                (None, false) => (Q::int(default_pct) * basis).scale(1, 100),
            }
        };
        let (bx, by, br) = (env.vp.0, env.vp.1, diag(env.vp));
        let kind = if first.name == "linearGradient" {
            Kind::Linear {
                x1: get("x1", 0, bx),
                y1: get("y1", 0, by),
                x2: get("x2", 100, bx),
                y2: get("y2", 0, by),
            }
        } else {
            let (cx, cy, r) = (get("cx", 50, bx), get("cy", 50, by), get("r", 50, br));
            let off = |name: &str, c: Q, basis: Q| match attr(name) {
                Some(_) => get(name, 50, basis),
                None => c,
            };
            let (fx, fy) = (off("fx", cx, bx), off("fy", cy, by));
            if (fx, fy) == (cx, cy) || r <= Q::ZERO {
                Kind::Radial { cx, cy, r }
            } else {
                Kind::Focal { cx, cy, r, fx, fy }
            }
        };
        let spread = match attr("spreadMethod") {
            Some("reflect") => Spread::Reflect,
            Some("repeat") => Spread::Repeat,
            _ => Spread::Pad,
        };
        Some(Src::Grad(Box::new(Gradient {
            kind,
            stops,
            spread,
            inv,
        })))
    }

    /// Add what `edges` cover to a mask.
    pub fn cover(
        &mut self,
        edges: &mut Edges,
        even_odd: bool,
        mask: &mut [u8],
    ) -> Result<(), DecodeError> {
        let w = self.w;
        let add = |y: usize, x0: usize, cov: &[u8]| {
            let start = (y * w) + x0;
            if let Some(row) = mask.get_mut(start..start + cov.len()) {
                for (d, c) in row.iter_mut().zip(cov) {
                    let (a, b) = (u32::from(*d), u32::from(*c));
                    *d = (a + b - super::paint::div255(a * b)).min(255) as u8;
                }
            }
        };
        fill(
            edges,
            even_odd,
            self.w,
            self.h,
            &mut self.work,
            MAX_WORK,
            add,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn _pt(x: i64, y: i64) -> super::super::geom::P {
        p(Q::int(x), Q::int(y))
    }

    #[test]
    fn viewport_math() {
        let vb = (Q::ZERO, Q::ZERO, Q::int(10), Q::int(10));
        // Meet, centred: a 10x10 box in 40x20 is scaled 2 and shifted 10.
        let m = viewport_transform(vb, None, Q::int(40), Q::int(20));
        let o = m.apply(_pt(0, 0));
        assert_eq!((o.x, o.y), (Q::int(10), Q::ZERO));
        assert_eq!(m.apply(_pt(10, 10)).x, Q::int(30));
        // Slice scales up to cover.
        let m = viewport_transform(vb, Some("xMinYMin slice"), Q::int(40), Q::int(20));
        assert_eq!(m.apply(_pt(10, 10)).x, Q::int(40));
        assert_eq!(m.apply(_pt(10, 10)).y, Q::int(40));
        // None stretches.
        let m = viewport_transform(vb, Some("none"), Q::int(40), Q::int(20));
        assert_eq!(m.apply(_pt(10, 10)), _pt(40, 20));
        // xMax aligns right.
        let m = viewport_transform(vb, Some("xMaxYMid meet"), Q::int(40), Q::int(20));
        assert_eq!(m.apply(_pt(0, 0)).x, Q::int(20));
    }
}
