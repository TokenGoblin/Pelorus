//! What a page asks the shapes of a drawing (SVG 2): how large one is, how long its line,
//! and where its coordinates are in the page. Out of the attributes, as they are now; the
//! drawing itself is for whoever paints it.

use std::rc::Rc;

use px_dom::{Node, NodeId, SVG};

use super::canvas::{Step, Words};
use super::geometry::Matrix;
use super::host::{
    self, DOMMatrix, DOMPoint, DOMRect, SVGElement, SVGGeometryElement, SVGGraphicsElement,
    SVGSVGElement,
};
use super::svg_values::Value;
use super::things::Thing;
use super::{H, Page, R, from_key, on};

type Point = (f64, f64);

/// How deep the groups are looked into, and how many elements of one.
const DEEP: usize = 64;
const MOST: usize = 1 << 16;
/// How many paths are kept as they were read.
const PATHS: usize = 1 << 13;
/// The pieces that a curve is measured in.
const PIECES: u32 = 64;

/// The interface of an SVG element by its name.
pub(super) fn interface_of(name: &str) -> &'static str {
    match name {
        "svg" => "SVGSVGElement",
        "g" => "SVGGElement",
        "path" => "SVGPathElement",
        "rect" => "SVGRectElement",
        "circle" => "SVGCircleElement",
        "ellipse" => "SVGEllipseElement",
        "line" => "SVGLineElement",
        "polyline" => "SVGPolylineElement",
        "polygon" => "SVGPolygonElement",
        "text" => "SVGTextElement",
        "tspan" => "SVGTSpanElement",
        "use" => "SVGUseElement",
        "image" => "SVGImageElement",
        "defs" => "SVGDefsElement",
        "a" => "SVGAElement",
        "symbol" => "SVGSymbolElement",
        "switch" => "SVGSwitchElement",
        "foreignObject" => "SVGForeignObjectElement",
        "textPath" => "SVGTextPathElement",
        "clipPath" => "SVGClipPathElement",
        "mask" => "SVGMaskElement",
        "pattern" => "SVGPatternElement",
        "linearGradient" => "SVGLinearGradientElement",
        "radialGradient" => "SVGRadialGradientElement",
        "stop" => "SVGStopElement",
        "marker" => "SVGMarkerElement",
        "title" => "SVGTitleElement",
        "desc" => "SVGDescElement",
        "metadata" => "SVGMetadataElement",
        "style" => "SVGStyleElement",
        "script" => "SVGScriptElement",
        _ => "SVGElement",
    }
}

/// The numbers in a text, whatever is between them.
pub(super) fn numbers(text: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut put = |word: &mut String| {
        if let Ok(n) = std::mem::take(word).parse::<f64>()
            && n.is_finite()
        {
            out.push(n);
        }
    };
    for c in text.chars() {
        let exponent = word.ends_with(['e', 'E']);
        let goes_on = c.is_ascii_digit()
            || c == '.' && !word.contains(['.', 'e', 'E'])
            || matches!(c, 'e' | 'E') && !word.is_empty() && !word.contains(['e', 'E'])
            || matches!(c, '-' | '+') && exponent;
        if !goes_on {
            put(&mut word);
        }
        if goes_on || matches!(c, '-' | '+' | '.') {
            word.push(c);
        }
    }
    put(&mut word);
    out
}

/// The matrix of a `transform` attribute. What is wrong in it makes all of it nothing.
pub(super) fn transform(text: &str) -> Matrix {
    let mut out = Matrix::IDENTITY;
    let mut rest = text.trim();
    while let Some((name, more)) = rest.split_once('(') {
        let Some((inside, more)) = more.split_once(')') else {
            return Matrix::IDENTITY;
        };
        let turn = |a: f64| {
            let (s, c) = a.to_radians().sin_cos();
            Matrix::flat([c, s, -s, c, 0., 0.])
        };
        let to = |x: f64, y: f64| Matrix::flat([1., 0., 0., 1., x, y]);
        let next = match (name.trim(), numbers(inside).as_slice()) {
            ("matrix", [a, b, c, d, e, f]) => Matrix::flat([*a, *b, *c, *d, *e, *f]),
            ("translate", [x]) => to(*x, 0.),
            ("translate", [x, y]) => to(*x, *y),
            ("scale", [s]) => Matrix::flat([*s, 0., 0., *s, 0., 0.]),
            ("scale", [x, y]) => Matrix::flat([*x, 0., 0., *y, 0., 0.]),
            ("rotate", [a]) => turn(*a),
            ("rotate", [a, x, y]) => to(*x, *y).times(&turn(*a)).times(&to(-x, -y)),
            ("skewX", [a]) => Matrix::flat([1., 0., a.to_radians().tan(), 1., 0., 0.]),
            ("skewY", [a]) => Matrix::flat([1., a.to_radians().tan(), 0., 1., 0., 0.]),
            _ => return Matrix::IDENTITY,
        };
        out = out.times(&next);
        rest = more.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }
    out
}

fn through(m: &Matrix, (x, y): Point) -> Point {
    let [a, b, c, d, e, f] = m.six();
    (a * x + c * y + e, b * x + d * y + f)
}

/// Where a curve is at `t`.
fn along(from: Point, a: Point, b: Point, to: Point, t: f64) -> Point {
    let u = 1. - t;
    let one = |p: f64, a: f64, b: f64, q: f64| {
        u * u * u * p + 3. * u * u * t * a + 3. * u * t * t * b + t * t * t * q
    };
    (one(from.0, a.0, b.0, to.0), one(from.1, a.1, b.1, to.1))
}

/// The smallest rectangle around some points: left, top, right, bottom.
#[derive(Clone, Copy, Default)]
struct Around(Option<[f64; 4]>);

impl Around {
    fn add(&mut self, (x, y): Point) {
        self.0 = Some(match self.0 {
            None => [x, y, x, y],
            Some([l, t, r, b]) => [l.min(x), t.min(y), r.max(x), b.max(y)],
        });
    }

    fn rect(self) -> [f64; 4] {
        let [l, t, r, b] = self.0.unwrap_or_default();
        [l, t, r - l, b - t]
    }
}

/// Where a curve turns back, along one axis.
fn turns(p: f64, a: f64, b: f64, q: f64) -> [f64; 2] {
    let (c, d, e) = (a - p, 2. * (b - 2. * a + p), q - 3. * b + 3. * a - p);
    if e.abs() < 1e-12 {
        return [-c / d, f64::NAN];
    }
    let root = (d * d - 4. * e * c).sqrt();
    [(-d + root) / (2. * e), (-d - root) / (2. * e)]
}

fn add_steps(steps: &[Step], m: &Matrix, out: &mut Around) {
    let mut at = (0., 0.);
    // A place that nothing is drawn from has no part in it.
    let mut begun = None;
    for step in steps {
        match *step {
            Step::Move(p) => begun = Some(through(m, p)),
            Step::Line(p) => {
                begun.take().into_iter().for_each(|b| out.add(b));
                out.add(through(m, p));
            }
            Step::Curve(a, b, to) => {
                begun.take().into_iter().for_each(|b| out.add(b));
                let [p, a, b, to] = [at, a, b, to].map(|p| through(m, p));
                let all = turns(p.0, a.0, b.0, to.0)
                    .into_iter()
                    .chain(turns(p.1, a.1, b.1, to.1));
                for t in all.filter(|t| (0. ..=1.).contains(t)) {
                    out.add(along(p, a, b, to, t));
                }
                out.add(to);
            }
            Step::Close => {}
        }
        if let Step::Move(p) | Step::Line(p) | Step::Curve(_, _, p) = *step {
            at = p;
        }
    }
}

/// The line in straight pieces: where each begins and ends.
fn pieces(steps: &[Step]) -> Vec<(Point, Point)> {
    let mut out = Vec::new();
    let (mut at, mut start) = ((0., 0.), (0., 0.));
    for step in steps {
        match *step {
            Step::Move(p) => {
                (at, start) = (p, p);
            }
            Step::Line(p) => {
                out.push((at, p));
                at = p;
            }
            Step::Curve(a, b, to) => {
                let from = at;
                for i in 1..=PIECES {
                    let p = along(from, a, b, to, f64::from(i) / f64::from(PIECES));
                    out.push((at, p));
                    at = p;
                }
            }
            Step::Close => {
                out.push((at, start));
                at = start;
            }
        }
    }
    out
}

/// Whether a point is inside a path, each part of which is taken to be closed.
fn turns_around(steps: &[Step], (x, y): Point, odd: bool) -> bool {
    let mut around = 0_i32;
    let mut cross = |(a, b): (Point, Point)| {
        if (a.1 <= y) == (b.1 <= y) {
            return;
        }
        if a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0) > x {
            around += if b.1 > a.1 { 1 } else { -1 };
        }
    };
    let parts = steps.split_inclusive(|s| matches!(s, Step::Close));
    let mut from = None;
    for part in parts {
        // A part goes on from where the last one was closed.
        let mut one: Vec<Step> = from.map(Step::Move).into_iter().collect();
        for step in part {
            if let Step::Move(p) = step {
                close(&one, &mut cross);
                one.clear();
                from = Some(*p);
            }
            one.push(*step);
        }
        close(&one, &mut cross);
    }
    if odd { around % 2 != 0 } else { around != 0 }
}

fn close(steps: &[Step], cross: &mut impl FnMut((Point, Point))) {
    let all = pieces(steps);
    if let (Some(first), Some(last)) = (all.first(), all.last()) {
        cross((last.1, first.0));
    }
    all.into_iter().for_each(cross);
}

/// How far a point is from a straight line that ends at both ends.
fn away_from((a, b): (Point, Point), at: Point) -> f64 {
    let (x, y) = (b.0 - a.0, b.1 - a.1);
    let all = x * x + y * y;
    let t = if all > 0. {
        (((at.0 - a.0) * x + (at.1 - a.1) * y) / all).clamp(0., 1.)
    } else {
        0.
    };
    long((at, (a.0 + t * x, a.1 + t * y)))
}

fn long((a, b): (Point, Point)) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

impl Page {
    /// The name of an SVG element.
    pub(super) fn svg_name(&self, id: NodeId) -> Option<String> {
        self.look(id, |n| {
            let name = n.element_name().filter(|n| &*n.ns == SVG);
            name.map(|n| n.local.to_string())
        })
        .ok()
        .flatten()
    }

    /// An attribute that is a length, in the units of the drawing.
    fn svg_number(&mut self, id: NodeId, name: &'static str) -> Option<f64> {
        let text = self.attribute_of(id, name)?;
        self.length_in(id, name, &text)
            .or_else(|| numbers(&text).first().copied())
    }

    /// The path of a shape in its own coordinates. `None` for what is none.
    fn shape(&mut self, id: NodeId) -> Option<Rc<Vec<Step>>> {
        let kind = self.svg_name(id)?;
        let mut n = |name| self.svg_number(id, name).unwrap_or(0.);
        let path = match kind.as_str() {
            "path" => self.attribute_of(id, "d").unwrap_or_default(),
            "line" => format!("M{} {}L{} {}", n("x1"), n("y1"), n("x2"), n("y2")),
            "rect" => {
                let (w, h) = (n("width").max(0.), n("height").max(0.));
                format!("M{} {}h{w}v{h}h{}z", n("x"), n("y"), -w)
            }
            name @ ("circle" | "ellipse") => {
                let (rx, ry) = match name {
                    "circle" => (n("r"), n("r")),
                    _ => (n("rx"), n("ry")),
                };
                let (left, y, wide) = (n("cx") - rx, n("cy"), 2. * rx);
                format!(
                    "M{left} {y}a{rx} {ry} 0 0 1 {wide} 0a{rx} {ry} 0 0 1 {} 0z",
                    -wide
                )
            }
            name @ ("polyline" | "polygon") => {
                let all = numbers(&self.attribute_of(id, "points").unwrap_or_default());
                let mut steps: Vec<Step> = Vec::new();
                for p in all.as_chunks::<2>().0 {
                    let at = (p[0], p[1]);
                    let first = steps.is_empty();
                    steps.push(if first {
                        Step::Move(at)
                    } else {
                        Step::Line(at)
                    });
                }
                if name == "polygon" {
                    steps.push(Step::Close);
                }
                return Some(Rc::new(steps));
            }
            _ => return None,
        };
        // A map has thousands, and they are asked for each time the pointer moves.
        if let Some((_, steps)) = self.paths.get(&id).filter(|p| p.0 == path) {
            return Some(Rc::clone(steps));
        }
        let steps = Rc::new(self.outside.svg_path(&path));
        if self.paths.len() >= PATHS {
            self.paths.clear();
        }
        self.paths.insert(id, (path, Rc::clone(&steps)));
        Some(steps)
    }

    /// Words, by the font that they are in.
    fn words_box(&mut self, id: NodeId) -> [f64; 4] {
        let font = self.outside.computed(id, None, "font");
        let words = Words {
            text: self
                .text_of(id)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            font: font.into(),
            spacing: "0px".into(),
            rtl: false,
        };
        let size = self.outside.measure(&words);
        let (x, y) = (self.svg_number(id, "x"), self.svg_number(id, "y"));
        let before = match self.attribute_of(id, "text-anchor").as_deref() {
            Some("middle") => size.width / 2.,
            Some("end") => size.width,
            _ => 0.,
        };
        [
            x.unwrap_or(0.) - before,
            y.unwrap_or(0.) - size.ascent,
            size.width,
            size.ascent + size.descent,
        ]
    }

    /// Everything in an element, through `m`.
    fn add_drawn(
        &mut self,
        id: NodeId,
        m: &Matrix,
        depth: usize,
        left: &mut usize,
        out: &mut Around,
    ) {
        if depth == 0 || *left == 0 {
            return;
        }
        *left -= 1;
        if let Some(steps) = self.shape(id) {
            return add_steps(&steps, m, out);
        }
        let boxed = match self.svg_name(id).as_deref() {
            Some("text" | "tspan") => Some(self.words_box(id)),
            Some("image") => {
                let mut n = |name| self.svg_number(id, name).unwrap_or(0.);
                Some([n("x"), n("y"), n("width"), n("height")])
            }
            Some("g" | "svg" | "a" | "switch") => None,
            Some("use") => {
                let Some((shown, own)) = self.used_by(id) else {
                    return;
                };
                let m = m.times(&own);
                if self.svg_name(shown).as_deref() == Some("symbol") {
                    return self.add_children(shown, &m, depth - 1, left, out);
                }
                return self.add_drawn(shown, &m, depth - 1, left, out);
            }
            _ => return,
        };
        if let Some([x, y, w, h]) = boxed {
            for p in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
                out.add(through(m, p));
            }
            return;
        }
        self.add_children(id, m, depth, left, out);
    }

    fn add_children(
        &mut self,
        id: NodeId,
        m: &Matrix,
        depth: usize,
        left: &mut usize,
        out: &mut Around,
    ) {
        if depth == 0 {
            return;
        }
        let children = self.arena.borrow().children(id).unwrap_or_default();
        for child in children {
            let own = self.inside_child(child);
            self.add_drawn(child, &m.times(&own), depth - 1, left, out);
        }
    }

    /// What a `<use>` shows, and from its coordinates to those around the `<use>`.
    fn used_by(&mut self, id: NodeId) -> Option<(NodeId, Matrix)> {
        let named = self.attribute_of(id, "href");
        let named = named.or_else(|| self.attribute_of(id, "xlink:href"))?;
        let root = self.arena.borrow().ancestors(id).last()?;
        let shown = self.by_id(root, named.trim().strip_prefix('#')?)?;
        // One that shows what it is in has no end.
        if shown == id || self.arena.borrow().ancestors(id).any(|n| n == shown) {
            return None;
        }
        let mut n = |name| self.svg_number(id, name);
        let at = [n("x").unwrap_or(0.), n("y").unwrap_or(0.)];
        let size = [n("width"), n("height")];
        let to = Matrix::flat([1., 0., 0., 1., at[0], at[1]]);
        let own = match self.svg_name(shown)?.as_str() {
            "symbol" | "svg" => {
                let (w, h) = self.view_of(id);
                self.view_box(shown, (size[0].unwrap_or(w), size[1].unwrap_or(h)))
            }
            _ => self.own_transform(shown),
        };
        Some((shown, to.times(&own)))
    }

    /// From the coordinates in an element of a drawing to those that it is in.
    fn inside_child(&mut self, id: NodeId) -> Matrix {
        if self.svg_name(id).as_deref() != Some("svg") {
            return self.own_transform(id);
        }
        let mut n = |name| self.svg_number(id, name);
        let at = [n("x").unwrap_or(0.), n("y").unwrap_or(0.)];
        let size = [n("width"), n("height")];
        let (w, h) = self.view_of(id);
        let own = self.view_box(id, (size[0].unwrap_or(w), size[1].unwrap_or(h)));
        Matrix::flat([1., 0., 0., 1., at[0], at[1]]).times(&own)
    }

    /// Where a shape of a drawing is seen: what is around it, as the page counts. `None` for
    /// what is no shape and for the drawing itself, which has a box.
    pub(super) fn around_shape(&mut self, id: NodeId) -> Option<[f64; 4]> {
        const SHOWN: [&str; 13] = [
            "path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "g", "a", "text",
            "tspan", "use", "image",
        ];
        let name = self.svg_name(id)?;
        if name != "svg" && !SHOWN.contains(&name.as_str()) {
            return None;
        }
        let outer = self.outermost_svg(id).filter(|o| *o != id)?;
        self.outside.boxed(outer)?;
        let m = self.matrix_out_of(id, true)?;
        let mut out = Around::default();
        self.add_drawn(id, &m, DEEP, &mut MOST.clone(), &mut out);
        out.0?;
        Some(out.rect().map(|n| f64::from(n as f32)))
    }

    fn outermost_svg(&self, id: NodeId) -> Option<NodeId> {
        let first = self.svg_around(id)?;
        std::iter::successors(Some(first), |s| self.svg_around(*s)).last()
    }

    /// The shape of a drawing that takes the pointer at a point of the window (SVG 2,
    /// section 15.6): the last that is drawn there.
    pub fn shape_at(&mut self, svg: NodeId, x: f64, y: f64) -> Option<NodeId> {
        if self.svg_name(svg)? != "svg" || self.svg_around(svg).is_some() {
            return None;
        }
        let first = self.arena.borrow().get(svg)?.first_child();
        first?;
        let m = self.matrix_out_of(svg, true)?;
        self.touched_in(svg, &m, (x, y), DEEP, &mut MOST.clone())
    }

    /// The part of `id` that is at a point, last to first.
    fn touched_in(
        &mut self,
        id: NodeId,
        m: &Matrix,
        at: Point,
        depth: usize,
        left: &mut usize,
    ) -> Option<NodeId> {
        if depth == 0 {
            return None;
        }
        let children = self.arena.borrow().children(id).unwrap_or_default();
        for child in children.into_iter().rev() {
            let Some(name) = self.svg_name(child) else {
                continue;
            };
            if *left == 0 {
                return None;
            }
            *left -= 1;
            let m = m.times(&self.inside_child(child));
            let found = match name.as_str() {
                "g" | "a" | "svg" | "switch" => self.touched_in(child, &m, at, depth - 1, left),
                _ => self.is_touched(child, &name, &m, at).then_some(child),
            };
            // What is not shown has nothing in it that is.
            if let Some(found) = found
                && self.outside.computed(child, None, "display") != "none"
            {
                return Some(found);
            }
        }
        None
    }

    /// Whether a shape is at a point, and takes the pointer there.
    fn is_touched(&mut self, id: NodeId, name: &str, m: &Matrix, at: Point) -> bool {
        let steps = self.shape(id);
        let mut around = Around::default();
        match (&steps, name) {
            // More than is needed, and quickly: where the points are that a curve is drawn by.
            (Some(steps), _) => {
                for step in steps.iter() {
                    match *step {
                        Step::Move(p) | Step::Line(p) => around.add(through(m, p)),
                        Step::Curve(a, b, c) => {
                            for p in [a, b, c] {
                                around.add(through(m, p));
                            }
                        }
                        Step::Close => {}
                    }
                }
            }
            (None, "text" | "image" | "use") => {
                self.add_drawn(id, m, DEEP, &mut MOST.clone(), &mut around);
            }
            _ => return false,
        }
        let Some([l, t, r, b]) = around.0 else {
            return false;
        };
        // How much of the page one unit of the drawing is, at the most.
        let [a, b2, c, d, ..] = m.six();
        let scale = a.hypot(b2).max(c.hypot(d));
        let mut said = |name: &str| self.outside.computed(id, None, name);
        let wide = numbers(&said("stroke-width")).first().copied();
        let wide = wide.unwrap_or(1.);
        let room = wide * scale;
        let near = |n: f64, from: f64, to: f64| (from - room..=to + room).contains(&n);
        if !near(at.0, l, r) || !near(at.1, t, b) {
            return false;
        }
        let how = said("pointer-events");
        let seen = said("visibility") == "visible";
        let [fill, stroke] = ["fill", "stroke"].map(|n| said(n) != "none");
        // Which of the two take it.
        let (inside, line) = match how.as_str() {
            "none" => return false,
            "all" | "bounding-box" => (true, true),
            "fill" => (true, false),
            "stroke" => (false, true),
            "painted" => (fill, stroke),
            "visible" => (seen, seen),
            "visibleFill" => (seen, false),
            "visibleStroke" => (false, seen),
            _ => (seen && fill, seen && stroke),
        };
        let Some(steps) = steps.filter(|_| how != "bounding-box") else {
            let mut around = Around::default();
            self.add_drawn(id, m, DEEP, &mut MOST.clone(), &mut around);
            let [l, t, r, b] = around.0.unwrap_or_default();
            let boxed = (l..=r).contains(&at.0) && (t..=b).contains(&at.1);
            return boxed && (inside || line);
        };
        let odd = said("fill-rule") == "evenodd";
        let (x, y) = through(&m.inverse(), at);
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let pieces = pieces(&steps);
        inside && turns_around(&steps, (x, y), odd)
            || line && pieces.iter().any(|p| away_from(*p, (x, y)) <= wide / 2.)
    }

    fn own_transform(&self, id: NodeId) -> Matrix {
        let text = self.attribute_of(id, "transform");
        text.map_or(Matrix::IDENTITY, |t| transform(&t))
    }

    /// The `<svg>` around an element.
    fn svg_around(&self, id: NodeId) -> Option<NodeId> {
        let mut at = id;
        loop {
            at = self.look(at, Node::parent).ok()??;
            if self.svg_name(at)? == "svg" {
                return Some(at);
            }
        }
    }

    /// The content box of an element, from the top left of the window.
    fn inside(&mut self, id: NodeId) -> [f64; 4] {
        let Some(b) = self.boxed(id) else {
            return [0.; 4];
        };
        let mut pad = |side: &str| {
            let given = self.outside.computed(id, None, side);
            numbers(&given).first().copied().unwrap_or(0.)
        };
        let [left, top] = ["padding-left", "padding-top"].map(&mut pad);
        let [right, bottom] = ["padding-right", "padding-bottom"].map(pad);
        let [x, y, ..] = b.border;
        let [cx, cy, w, h] = b.client;
        [
            x + cx + left,
            y + cy + top,
            w - left - right,
            h - top - bottom,
        ]
    }

    /// From the coordinates in an `<svg>` to the box that shows it.
    fn view_box(&mut self, svg: NodeId, (w, h): Point) -> Matrix {
        let all = numbers(&self.attribute_of(svg, "viewBox").unwrap_or_default());
        let [x, y, bw, bh] = all.as_slice() else {
            return Matrix::IDENTITY;
        };
        if *bw <= 0. || *bh <= 0. {
            return Matrix::IDENTITY;
        }
        let how = self.attribute_of(svg, "preserveAspectRatio");
        let how = how.unwrap_or_default();
        let (mut sx, mut sy) = (w / bw, h / bh);
        if !how.contains("none") {
            let one = if how.contains("slice") {
                sx.max(sy)
            } else {
                sx.min(sy)
            };
            (sx, sy) = (one, one);
        }
        let part = |low: &str, high: &str| match () {
            () if how.contains(low) => 0.,
            () if how.contains(high) => 1.,
            () => 0.5,
        };
        let left = (w - bw * sx) * part("xMin", "xMax");
        let top = (h - bh * sy) * part("YMin", "YMax");
        Matrix::flat([sx, 0., 0., sy, left - x * sx, top - y * sy])
    }

    /// From the coordinates of an element to the box of the outermost `<svg>`, or to the
    /// window.
    fn matrix_out_of(&mut self, id: NodeId, window: bool) -> Option<Matrix> {
        let mut m = Matrix::IDENTITY;
        let mut at = id;
        for _ in 0..DEEP {
            if self.svg_name(at).as_deref() == Some("svg") {
                let outer = self.svg_around(at).is_none();
                let [x, y, w, h] = if outer {
                    self.inside(at)
                } else {
                    let mut n = |name| self.svg_number(at, name).unwrap_or(0.);
                    [n("x"), n("y"), n("width"), n("height")]
                };
                m = self.view_box(at, (w, h)).times(&m);
                if !window {
                    return Some(m);
                }
                m = Matrix::flat([1., 0., 0., 1., x, y]).times(&m);
                if outer {
                    return Some(m);
                }
            } else {
                m = self.own_transform(at).times(&m);
            }
            let parent = self.arena.borrow().get(at)?.parent()?;
            self.svg_name(parent)?;
            at = parent;
        }
        None
    }

    /// How large what an element is in counts itself: what a part of it (`50%`) is of.
    pub(super) fn view_of(&mut self, id: NodeId) -> Point {
        let Some(svg) = self.svg_around(id) else {
            // The outermost one is a box of the page's.
            let parent = self.arena.borrow().get(id).and_then(Node::parent);
            let [_, _, w, h] = parent.map_or([0.; 4], |p| self.inside(p));
            return (w, h);
        };
        let given = numbers(&self.attribute_of(svg, "viewBox").unwrap_or_default());
        if let [_, _, w, h] = given.as_slice() {
            return (*w, *h);
        }
        let [_, _, w, h] = self.inside(svg);
        (w, h)
    }

    pub(super) fn owner_svg<T>(&mut self, this: H<SVGElement>) -> R<Option<H<T>>> {
        let id = self.node(this)?;
        Ok(self.svg_around(id).map(on))
    }

    pub(super) fn new_point<T>(&mut self, (x, y): Point) -> H<T> {
        from_key(self.things.add(Thing::Point([x, y, 0., 1.])))
    }
}

impl host::SVGGraphicsElementHost for Page {
    fn get_b_box(&mut self, this: H<SVGGraphicsElement>) -> R<H<DOMRect>> {
        let id = self.node(this)?;
        let mut out = Around::default();
        self.add_drawn(id, &Matrix::IDENTITY, DEEP, &mut MOST.clone(), &mut out);
        // Single precision, as SVG has its numbers: a page is not to see 20.000000000000007.
        let rect = out.rect().map(|n| f64::from(n as f32));
        Ok(from_key(self.things.add(Thing::Rect(rect))))
    }

    fn get_ctm(&mut self, this: H<SVGGraphicsElement>) -> R<Option<H<DOMMatrix>>> {
        let id = self.node(this)?;
        let m = self.matrix_out_of(id, false);
        Ok(m.map(|m| self.new_matrix(m)))
    }

    fn get_screen_ctm(&mut self, this: H<SVGGraphicsElement>) -> R<Option<H<DOMMatrix>>> {
        let id = self.node(this)?;
        let m = self.matrix_out_of(id, true);
        Ok(m.map(|m| self.new_matrix(m)))
    }

    fn transform(&mut self, this: H<SVGGraphicsElement>) -> R<H<host::SVGAnimatedTransformList>> {
        self.svg_of(this, "transform")
    }
}

impl host::SVGGeometryElementHost for Page {
    fn get_total_length(&mut self, this: H<SVGGeometryElement>) -> R<f64> {
        let id = self.node(this)?;
        let steps = self.shape(id).unwrap_or_default();
        Ok(pieces(&steps).into_iter().map(long).sum())
    }

    fn get_point_at_length(
        &mut self,
        this: H<SVGGeometryElement>,
        distance: f64,
    ) -> R<H<DOMPoint>> {
        let id = self.node(this)?;
        let steps = self.shape(id).unwrap_or_default();
        let all = pieces(&steps);
        let mut left = if distance.is_finite() {
            distance.max(0.)
        } else {
            0.
        };
        let mut found = all.last().map_or((0., 0.), |p| p.1);
        for (a, b) in all {
            let size = long((a, b));
            if left <= size {
                let t = if size > 0. { left / size } else { 0. };
                found = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                break;
            }
            left -= size;
        }
        Ok(self.new_point(found))
    }

    fn path_length(&mut self, this: H<SVGGeometryElement>) -> R<H<host::SVGAnimatedNumber>> {
        self.svg_of(this, "pathLength")
    }
}

impl host::SVGTextContentElementHost for Page {
    fn get_number_of_chars(&mut self, this: H<host::SVGTextContentElement>) -> R<i32> {
        let id = self.node(this)?;
        Ok(self.text_of(id).encode_utf16().count() as i32)
    }

    fn get_computed_text_length(&mut self, this: H<host::SVGTextContentElement>) -> R<f32> {
        let id = self.node(this)?;
        let [_, _, wide, _] = self.words_box(id);
        Ok(wide as f32)
    }
}

impl host::SVGSVGElementHost for Page {
    fn create_svg_point(&mut self, _: H<SVGSVGElement>) -> R<H<DOMPoint>> {
        Ok(self.new_point((0., 0.)))
    }

    fn create_svg_matrix(&mut self, _: H<SVGSVGElement>) -> R<H<DOMMatrix>> {
        Ok(self.new_matrix(Matrix::IDENTITY))
    }

    fn create_svg_rect(&mut self, _: H<SVGSVGElement>) -> R<H<DOMRect>> {
        Ok(from_key(self.things.add(Thing::Rect([0.; 4]))))
    }

    fn create_svg_length(&mut self, _: H<SVGSVGElement>) -> R<H<host::SVGLength>> {
        Ok(self.new_length())
    }

    fn create_svg_number(&mut self, _: H<SVGSVGElement>) -> R<H<host::SVGNumber>> {
        Ok(self.svg_new(Value::Number(0.)))
    }

    fn create_svg_transform(&mut self, _: H<SVGSVGElement>) -> R<H<host::SVGTransform>> {
        Ok(self.new_transform(Matrix::IDENTITY))
    }

    fn create_svg_transform_from_matrix(
        &mut self,
        _: H<SVGSVGElement>,
        matrix: H<host::DOMMatrixReadOnly>,
    ) -> R<H<host::SVGTransform>> {
        let m = self.matrix(matrix)?;
        Ok(self.new_transform(m))
    }

    fn get_element_by_id(
        &mut self,
        this: H<SVGSVGElement>,
        wanted: String,
    ) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.by_id(id, &wanted).map(on))
    }

    fn x(&mut self, this: H<SVGSVGElement>) -> R<H<host::SVGAnimatedLength>> {
        self.svg_of(this, "x")
    }

    fn y(&mut self, this: H<SVGSVGElement>) -> R<H<host::SVGAnimatedLength>> {
        self.svg_of(this, "y")
    }

    fn width(&mut self, this: H<SVGSVGElement>) -> R<H<host::SVGAnimatedLength>> {
        self.svg_of(this, "width")
    }

    fn height(&mut self, this: H<SVGSVGElement>) -> R<H<host::SVGAnimatedLength>> {
        self.svg_of(this, "height")
    }

    fn view_box(&mut self, this: H<SVGSVGElement>) -> R<H<host::SVGAnimatedRect>> {
        self.svg_of(this, "viewBox")
    }

    fn suspend_redraw(&mut self, _: H<SVGSVGElement>, _: u32) -> R<u32> {
        Ok(1)
    }

    fn unsuspend_redraw(&mut self, _: H<SVGSVGElement>, _: u32) -> R<()> {
        Ok(())
    }

    fn unsuspend_redraw_all(&mut self, _: H<SVGSVGElement>) -> R<()> {
        Ok(())
    }

    fn force_redraw(&mut self, _: H<SVGSVGElement>) -> R<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_need_nothing_between_them() {
        assert_eq!(numbers("1-2.5.5e1,3"), [1., -2.5, 5., 3.]);
        assert_eq!(numbers("12px"), [12.]);
        assert_eq!(numbers("none"), Vec::<f64>::new());
    }

    #[test]
    fn transforms_are_read_as_svg_writes_them() {
        let at = |t: &str, p| through(&transform(t), p);
        assert_eq!(at("translate(10 20) scale(2)", (1., 1.)), (12., 22.));
        let (x, y) = at("rotate(90, 5, 5)", (5., 0.));
        assert!((x - 10.).abs() < 1e-9 && (y - 5.).abs() < 1e-9);
        assert_eq!(at("translate(10 20) wobble(2)", (1., 1.)), (1., 1.));
    }
}
