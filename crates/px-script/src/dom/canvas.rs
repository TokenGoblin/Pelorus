//! `<canvas>` and its 2D context (HTML, "the 2D rendering context", ADR 069): what script
//! has set, and what it draws. The pixels are outside ([`Easel`]), where
//! pictures and fonts are; here is no more than numbers and names.
//!
//! A page can read back what it drew (`getImageData`, `toDataURL`), but not once a picture
//! of another site is in it.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArrayBuffer, JsUint8ClampedArray};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};
use px_dom::NodeId;

use super::geometry::{Matrix, matrix_of};
use super::host::{
    self, CanvasDirection, CanvasGradient, CanvasLineCap, CanvasLineJoin, CanvasPattern,
    CanvasRenderingContext2D, CanvasTextAlign, CanvasTextBaseline, HTMLCanvasElement, ImageData,
    ImageSmoothingQuality, Path2D, TextMetrics, rt,
};
use super::html::leading_number;
use super::things::Thing;
use super::{H, Kind, Page, R, boa, from_key, key, node_id, on};

/// Most steps of one path.
const MOST_STEPS: usize = 1 << 20;
/// Most states kept by `save()`.
const MOST_SAVED: usize = 1 << 12;
/// Most pixels taken out of a canvas at once.
const MOST_PIXELS: u64 = 1 << 24;

type Point = (f64, f64);

/// A step of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Move(Point),
    Line(Point),
    Curve(Point, Point, Point),
    Close,
}

/// A path, whose points are where the matrix of the time put them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Track {
    steps: Rc<Vec<Step>>,
    start: Point,
    at: Option<Point>,
}

fn through(m: &[f64; 6], (x, y): Point) -> Point {
    let [a, b, c, d, e, f] = *m;
    (a * x + c * y + e, b * x + d * y + f)
}

pub(super) const PLAIN: [f64; 6] = [1., 0., 0., 1., 0., 0.];

/// The other way around, if there is one.
fn back(m: &[f64; 6]) -> Option<[f64; 6]> {
    let [a, b, c, d, e, f] = *m;
    let det = a * d - b * c;
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let (a2, b2, c2, d2) = (d / det, -b / det, -c / det, a / det);
    Some([a2, b2, c2, d2, -(a2 * e + c2 * f), -(b2 * e + d2 * f)])
}

/// Everything a path is given has to be a number that there is.
fn all_there(all: &[f64]) -> bool {
    all.iter().all(|v| v.is_finite())
}

impl Track {
    fn push(&mut self, step: Step) {
        let steps = Rc::make_mut(&mut self.steps);
        if steps.len() < MOST_STEPS {
            steps.push(step);
        }
    }

    fn move_to(&mut self, p: Point) {
        self.push(Step::Move(p));
        self.start = p;
        self.at = Some(p);
    }

    /// Make sure there is a point to go on from.
    fn ensure(&mut self, p: Point) -> Point {
        match self.at {
            Some(at) => at,
            None => {
                self.move_to(p);
                p
            }
        }
    }

    fn line_to(&mut self, p: Point) {
        if self.at.is_none() {
            return self.move_to(p);
        }
        self.push(Step::Line(p));
        self.at = Some(p);
    }

    fn quad_to(&mut self, by: Point, to: Point) {
        let from = self.ensure(by);
        let near = |p: Point| (p.0 + (by.0 - p.0) * 2. / 3., p.1 + (by.1 - p.1) * 2. / 3.);
        self.curve_to(near(from), near(to), to);
    }

    fn curve_to(&mut self, a: Point, b: Point, to: Point) {
        self.ensure(a);
        self.push(Step::Curve(a, b, to));
        self.at = Some(to);
    }

    fn close(&mut self) {
        if self.at.is_some() {
            self.push(Step::Close);
            self.at = Some(self.start);
        }
    }

    fn rect(&mut self, m: &[f64; 6], x: f64, y: f64, w: f64, h: f64) {
        self.move_to(through(m, (x, y)));
        for p in [(x + w, y), (x + w, y + h), (x, y + h)] {
            self.line_to(through(m, p));
        }
        self.close();
        self.move_to(through(m, (x, y)));
    }

    fn arc_to(&mut self, m: &[f64; 6], p1: Point, p2: Point, r: f64) {
        let first = self.ensure(through(m, p1));
        let Some(p0) = back(m).map(|b| through(&b, first)) else {
            return;
        };
        let (a, b) = ((p0.0 - p1.0, p0.1 - p1.1), (p2.0 - p1.0, p2.1 - p1.1));
        let (la, lb) = (a.0.hypot(a.1), b.0.hypot(b.1));
        let cross = a.0 * b.1 - a.1 * b.0;
        if la == 0. || lb == 0. || cross == 0. || r == 0. {
            return self.line_to(through(m, p1));
        }
        let (a, b) = ((a.0 / la, a.1 / la), (b.0 / lb, b.1 / lb));
        let half = (a.0 * b.0 + a.1 * b.1).clamp(-1., 1.).acos() / 2.;
        let far = r / half.tan();
        let on = |d: Point| (p1.0 + d.0 * far, p1.1 + d.1 * far);
        let middle = ((a.0 + b.0), (a.1 + b.1));
        let long = middle.0.hypot(middle.1);
        let out = r / half.sin() / long;
        let centre = (p1.0 + middle.0 * out, p1.1 + middle.1 * out);
        let angle = |p: Point| (p.1 - centre.1).atan2(p.0 - centre.0);
        let (from, to) = (on(a), on(b));
        self.line_to(through(m, from));
        self.round(m, centre, (r, r), 0., (angle(from), angle(to)), cross > 0.);
    }

    /// Along an ellipse, with a line to where it starts.
    fn round(
        &mut self,
        m: &[f64; 6],
        centre: Point,
        (rx, ry): Point,
        turn: f64,
        (from, to): (f64, f64),
        backwards: bool,
    ) {
        use std::f64::consts::{FRAC_PI_2, TAU};
        let mut sweep = to - from;
        if backwards {
            sweep = if sweep <= -TAU {
                -TAU
            } else {
                -(from - to).rem_euclid(TAU)
            };
            if from - to != 0. && sweep == 0. {
                sweep = -TAU;
            }
        } else {
            sweep = if sweep >= TAU {
                TAU
            } else {
                sweep.rem_euclid(TAU)
            };
            if to - from != 0. && sweep == 0. {
                sweep = TAU;
            }
        }
        let (s, c) = turn.sin_cos();
        let put = |x: f64, y: f64| {
            let (x, y) = (x * rx, y * ry);
            through(m, (centre.0 + x * c - y * s, centre.1 + x * s + y * c))
        };
        self.line_to(put(from.cos(), from.sin()));
        let parts = (sweep.abs() / FRAC_PI_2).ceil().clamp(0., 4.) as u32;
        let step = sweep / f64::from(parts.max(1));
        let k = 4. / 3. * (step / 4.).tan();
        for i in 0..parts {
            let a = from + step * f64::from(i);
            let b = a + step;
            let ((sa, ca), (sb, cb)) = (a.sin_cos(), b.sin_cos());
            self.curve_to(
                put(ca - k * sa, sa + k * ca),
                put(cb + k * sb, sb - k * cb),
                put(cb, sb),
            );
        }
    }

    fn round_rect(&mut self, m: &[f64; 6], [x, y, w, h]: [f64; 4], radii: [Point; 4]) {
        // Read clockwise from the top left, whichever way the rectangle goes.
        let mut r = radii;
        if w < 0. {
            r = [r[1], r[0], r[3], r[2]];
        }
        if h < 0. {
            r = [r[3], r[2], r[1], r[0]];
        }
        let (x, y, w, h) = (x.min(x + w), y.min(y + h), w.abs(), h.abs());
        let sums = [
            (w, r[0].0 + r[1].0),
            (h, r[1].1 + r[2].1),
            (w, r[2].0 + r[3].0),
            (h, r[3].1 + r[0].1),
        ];
        let by = sums
            .iter()
            .filter(|(side, sum)| *sum > *side)
            .fold(1f64, |by, (side, sum)| by.min(side / sum));
        let r = r.map(|(a, b)| (a * by, b * by));
        let k = 0.447_715_250_169_207;
        let at = |px: f64, py: f64| through(m, (px, py));
        let (x2, y2) = (x + w, y + h);
        self.move_to(at(x + r[0].0, y));
        self.line_to(at(x2 - r[1].0, y));
        self.curve_to(
            at(x2 - r[1].0 * k, y),
            at(x2, y + r[1].1 * k),
            at(x2, y + r[1].1),
        );
        self.line_to(at(x2, y2 - r[2].1));
        self.curve_to(
            at(x2, y2 - r[2].1 * k),
            at(x2 - r[2].0 * k, y2),
            at(x2 - r[2].0, y2),
        );
        self.line_to(at(x + r[3].0, y2));
        self.curve_to(
            at(x + r[3].0 * k, y2),
            at(x, y2 - r[3].1 * k),
            at(x, y2 - r[3].1),
        );
        self.line_to(at(x, y + r[0].1));
        self.curve_to(
            at(x, y + r[0].1 * k),
            at(x + r[0].0 * k, y),
            at(x + r[0].0, y),
        );
        self.close();
        self.move_to(at(x, y));
    }

    fn add(&mut self, steps: &[Step], m: &[f64; 6]) {
        for step in steps {
            match *step {
                Step::Move(p) => self.move_to(through(m, p)),
                Step::Line(p) => self.line_to(through(m, p)),
                Step::Curve(a, b, p) => {
                    self.curve_to(through(m, a), through(m, b), through(m, p));
                }
                Step::Close => self.close(),
            }
        }
    }
}

/// A picture as it was when it was asked for. What is in it is for whoever made it.
#[derive(Clone)]
pub struct Bits {
    pub size: (u32, u32),
    /// Script may see what is in it.
    pub clean: bool,
    pub of: Rc<dyn Any>,
}

impl std::fmt::Debug for Bits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bits({:?})", self.size)
    }
}

/// The colours of a gradient, by how far on the way each is.
pub type Stops = Vec<(f64, [u8; 4])>;

/// What to draw with. The numbers go through the matrix of what is drawn.
#[derive(Clone, Debug)]
pub enum Ink {
    Color([u8; 4]),
    /// From one point to another.
    Linear([f64; 4], Stops),
    /// From one circle to another: each its centre and its radius.
    Circles([f64; 6], Stops),
    /// An angle, and the point it is around.
    Around([f64; 3], Stops),
    Tile {
        of: Bits,
        repeat: (bool, bool),
        matrix: [f64; 6],
    },
}

/// How a line is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Pen {
    pub width: f64,
    pub cap: CanvasLineCap,
    pub join: CanvasLineJoin,
    pub miter: f64,
    pub dashes: Rc<Vec<f64>>,
    pub offset: f64,
}

/// Words in a font: CSS says how they look.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Words {
    pub text: String,
    pub font: Rc<str>,
    /// Extra room after each letter, in CSS; empty for none.
    pub spacing: Rc<str>,
    pub rtl: bool,
}

/// How large they come out, in px. Up and down are from the baseline, left from where the
/// words start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measured {
    pub width: f64,
    pub ascent: f64,
    pub descent: f64,
    /// Of what is drawn: how far it goes left, up, right and down.
    pub ink: [f64; 4],
    pub size: f64,
}

/// A path to draw, or to look for a point in.
#[derive(Clone, Debug)]
pub struct Outline {
    pub steps: Rc<Vec<Step>>,
    /// From its coordinates to the pixels.
    pub matrix: [f64; 6],
    pub even_odd: bool,
    /// Its line rather than what is in it.
    pub pen: Option<Pen>,
}

#[derive(Clone, Debug)]
pub enum What {
    Shape(Outline),
    /// Take away what is there.
    Clear(Outline),
    Words {
        words: Words,
        at: Point,
        /// By how much they are made narrower.
        narrow: f64,
        matrix: [f64; 6],
        pen: Option<Pen>,
    },
    /// A part of a picture (left, top, width, height) into a rectangle.
    Picture {
        of: Bits,
        from: [f64; 4],
        to: [f64; 4],
        matrix: [f64; 6],
        smooth: bool,
    },
}

/// Where may be drawn: in this path, and in the one before.
pub struct Clip {
    pub path: Outline,
    pub within: Option<Rc<Clip>>,
    /// What it comes to in pixels, for whoever worked it out to put here.
    pub made: RefCell<Option<Rc<[u8]>>>,
}

impl std::fmt::Debug for Clip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Clip({:?})", self.path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cast {
    pub color: [u8; 4],
    pub blur: f64,
    pub offset: Point,
}

/// Something to draw, and how.
#[derive(Clone, Debug)]
pub struct Drawing {
    pub what: What,
    pub ink: Ink,
    /// What the ink's own coordinates go through.
    pub matrix: [f64; 6],
    pub alpha: f64,
    /// As `globalCompositeOperation` has it.
    pub op: Rc<str>,
    pub clip: Option<Rc<Clip>>,
    pub shadow: Option<Cast>,
}

/// Where canvases are: the pixels, and what is drawn with.
pub trait Easel {
    /// This canvas has so many clear pixels now, or black ones when nothing is ever to be
    /// seen through it.
    fn new_board(&mut self, node: NodeId, size: (u32, u32), opaque: bool);
    fn drop_board(&mut self, node: NodeId);
    fn draw(&mut self, node: NodeId, drawing: &Drawing);
    /// What canvases show has changed.
    fn redrawn(&mut self);
    /// The pixels of a rectangle, four bytes for each and not multiplied; those outside of
    /// the canvas are clear.
    fn read_board(&mut self, node: NodeId, at: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>>;
    /// Put pixels in rows of `width` so that their first is at `at`, but only those of
    /// them in `part` (left, top, right, bottom).
    fn write_board(
        &mut self,
        node: NodeId,
        at: (i32, i32),
        width: u32,
        pixels: &[u8],
        part: [u32; 4],
    );
    /// The canvas as a file, all clear when nothing was ever drawn on it: a PNG, or a JPEG
    /// as good as this from 1 to 100.
    fn board_file(&mut self, node: NodeId, size: (u32, u32), jpeg: Option<u8>) -> Option<Vec<u8>>;
    /// The picture in a file.
    fn decode(&mut self, file: &[u8]) -> Option<Bits>;
    /// One of these pixels, four bytes for each and not multiplied.
    fn bits_with(&mut self, size: (u32, u32), pixels: Vec<u8>) -> Option<Bits>;
    /// The pixels of one. `None` where a page is not to have them.
    fn pixels(&mut self, of: &Bits) -> Option<Vec<u8>>;
    /// What a drawing makes of so many clear pixels.
    fn drawn(&mut self, size: (u32, u32), drawing: &Drawing) -> Option<Bits>;
    /// What a picture, a video or a canvas shows now, if there is anything.
    fn bits(&mut self, node: NodeId) -> Option<Bits>;
    /// Whether a point is in what would be drawn.
    fn holds(&mut self, outline: &Outline, at: (f64, f64)) -> bool;
    fn measure(&mut self, words: &Words) -> Measured;
    /// The colour that CSS writes so.
    fn color(&mut self, text: &str) -> Option<[u8; 4]>;
    /// The path that SVG writes so, as far as it makes sense.
    fn svg_path(&mut self, text: &str) -> Vec<Step>;
}

/// The names of the ways to put pixels together.
const OPERATORS: [&str; 26] = [
    "source-over",
    "source-in",
    "source-out",
    "source-atop",
    "destination-over",
    "destination-in",
    "destination-out",
    "destination-atop",
    "lighter",
    "copy",
    "xor",
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "color-dodge",
    "color-burn",
    "hard-light",
    "soft-light",
    "difference",
    "exclusion",
    "hue",
    "saturation",
    "color",
    "luminosity",
];

/// A `CanvasGradient`.
#[derive(Clone, Debug)]
pub(crate) enum Way {
    Linear([f64; 4]),
    Circles([f64; 6]),
    Around([f64; 3]),
}

pub(crate) struct Gradient {
    way: Way,
    stops: Stops,
}

/// A `CanvasPattern`.
pub(crate) struct Pattern {
    of: Bits,
    repeat: (bool, bool),
    matrix: [f64; 6],
}

/// `fillStyle` and `strokeStyle`.
#[derive(Clone)]
enum Style {
    Color([u8; 4]),
    Gradient(Rc<RefCell<Gradient>>),
    Pattern(Rc<RefCell<Pattern>>),
}

#[derive(Clone)]
struct State {
    matrix: [f64; 6],
    fill: Style,
    stroke: Style,
    alpha: f64,
    op: Rc<str>,
    smooth: bool,
    quality: ImageSmoothingQuality,
    shadow: Cast,
    pen: Pen,
    font: Rc<str>,
    align: CanvasTextAlign,
    baseline: CanvasTextBaseline,
    direction: CanvasDirection,
    spacing: Rc<str>,
    clip: Option<Rc<Clip>>,
}

const BLACK: [u8; 4] = [0, 0, 0, 255];

impl Default for State {
    fn default() -> State {
        State {
            matrix: PLAIN,
            fill: Style::Color(BLACK),
            stroke: Style::Color(BLACK),
            alpha: 1.,
            op: "source-over".into(),
            smooth: true,
            quality: ImageSmoothingQuality::Low,
            shadow: Cast {
                color: [0; 4],
                blur: 0.,
                offset: (0., 0.),
            },
            pen: Pen {
                width: 1.,
                cap: CanvasLineCap::Butt,
                join: CanvasLineJoin::Miter,
                miter: 10.,
                dashes: Rc::default(),
                offset: 0.,
            },
            font: "10px sans-serif".into(),
            align: CanvasTextAlign::Start,
            baseline: CanvasTextBaseline::Alphabetic,
            direction: CanvasDirection::Inherit,
            spacing: "0px".into(),
            clip: None,
        }
    }
}

/// The context of a canvas.
pub(crate) struct Drawn {
    state: State,
    saved: Vec<State>,
    path: Track,
    size: (u32, u32),
    /// There is nothing of another site in it.
    clean: bool,
    opaque: bool,
}

#[derive(Default)]
pub(crate) struct Canvases {
    all: HashMap<NodeId, Drawn>,
    /// Fonts as they were given, and as they are written out if they are any.
    fonts: HashMap<String, Option<Rc<str>>>,
    /// Those that are an `OffscreenCanvas`.
    pub loose: HashSet<NodeId>,
    /// How many bytes the pictures and canvases have that scripts made since it was last looked which of
    /// them they still hold. The collector does not know that they are large.
    pub fresh: u64,
}

impl Canvases {
    /// These are not there any more. Returns those that had pixels.
    pub fn forget(&mut self, gone: &dyn Fn(&NodeId) -> bool) -> Vec<NodeId> {
        let had: Vec<NodeId> = self.all.keys().copied().filter(gone).collect();
        self.all.retain(|n, _| !gone(n));
        self.loose.retain(|n| !gone(n));
        had
    }
}

type Ctx = CanvasRenderingContext2D;

fn node_of<T>(this: H<T>) -> Option<NodeId> {
    let (index, generation) = key(this);
    node_id(index, generation)
}

fn color_text([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 {
        return format!("#{r:02x}{g:02x}{b:02x}");
    }
    // Two places where they say which of the 256 it is, else three.
    let of = |places: f64| (f64::from(a) / 255. * places).round() / places;
    let two = of(100.);
    let alpha = if (two * 255.).round() == f64::from(a) {
        two
    } else {
        of(1000.)
    };
    format!("rgba({r}, {g}, {b}, {alpha})")
}

impl Page {
    fn drawn(&mut self, this: H<Ctx>) -> R<&mut Drawn> {
        node_of(this)
            .and_then(|n| self.canvases.all.get_mut(&n))
            .ok_or(rt::HostError::Stale)
    }

    fn state(&mut self, this: H<Ctx>) -> R<&mut State> {
        self.drawn(this).map(|d| &mut d.state)
    }

    pub(super) fn size_of_canvas(&self, id: NodeId) -> (u32, u32) {
        let of = |name: &str, missing: u32| {
            let text = self.attribute_of(id, name).unwrap_or_default();
            leading_number(&text).unwrap_or(missing)
        };
        (of("width", 300), of("height", 150))
    }

    /// Its context, made if there is none.
    fn context_of(&mut self, id: NodeId, opaque: bool) {
        if self.canvases.all.contains_key(&id) {
            return;
        }
        let size = self.size_of_canvas(id);
        self.canvases.fresh += u64::from(size.0) * u64::from(size.1) * 4;
        self.outside.new_board(id, size, opaque);
        let drawn = Drawn {
            state: State::default(),
            saved: Vec::new(),
            path: Track::default(),
            size,
            clean: true,
            opaque,
        };
        self.canvases.all.insert(id, drawn);
    }

    /// Its `width` or `height` was set, which clears it even when it is the same as before.
    pub(super) fn canvas_resized(&mut self, id: NodeId) {
        if let Some(had) = self.canvases.all.remove(&id) {
            self.context_of(id, had.opaque);
            self.outside.redrawn();
        }
    }

    /// What is on it, which is clear from then on.
    pub(super) fn take_canvas(&mut self, id: NodeId) -> Option<Bits> {
        let d = self.canvases.all.get_mut(&id)?;
        let (size, opaque) = (d.size, d.opaque);
        let clean = std::mem::replace(&mut d.clean, true);
        let of = self.outside.bits(id)?;
        self.outside.new_board(id, size, opaque);
        Some(Bits { clean, ..of })
    }

    /// The path of the context or of a `Path2D`, changed with the matrix of the time.
    fn walk<T>(&mut self, this: H<T>, f: impl FnOnce(&mut Track, &[f64; 6])) -> R<()> {
        if let Some(Thing::Path(track)) = self.things.get_mut(key(this)) {
            f(track, &PLAIN);
            return Ok(());
        }
        let d = self.drawn(super::cast(this))?;
        let m = d.state.matrix;
        f(&mut d.path, &m);
        Ok(())
    }

    fn ink(&self, style: &Style) -> Ink {
        match style {
            Style::Color(c) => Ink::Color(*c),
            Style::Gradient(g) => {
                let g = g.borrow();
                let stops = g.stops.clone();
                match g.way {
                    Way::Linear(l) => Ink::Linear(l, stops),
                    Way::Circles(c) => Ink::Circles(c, stops),
                    Way::Around(a) => Ink::Around(a, stops),
                }
            }
            Style::Pattern(p) => {
                let p = p.borrow();
                Ink::Tile {
                    of: p.of.clone(),
                    repeat: p.repeat,
                    matrix: p.matrix,
                }
            }
        }
    }

    /// Draw something in the style that is set for filling, or for lines.
    fn paint(&mut self, id: NodeId, what: What, lines: bool) {
        let Some(d) = self.canvases.all.get(&id) else {
            return;
        };
        let s = &d.state;
        let style = if lines { &s.stroke } else { &s.fill };
        let ink = self.ink(style);
        let clean = match (&ink, &what) {
            (_, What::Picture { of, .. }) | (Ink::Tile { of, .. }, _) => of.clean,
            _ => true,
        };
        let shadow =
            Some(s.shadow).filter(|c| c.color[3] > 0 && (c.blur > 0. || c.offset != (0., 0.)));
        let drawing = Drawing {
            what,
            ink,
            matrix: s.matrix,
            alpha: s.alpha,
            op: Rc::clone(&s.op),
            clip: s.clip.clone(),
            shadow,
        };
        if let Some(d) = self.canvases.all.get_mut(&id) {
            d.clean &= clean;
        }
        self.outside.draw(id, &drawing);
        self.outside.redrawn();
    }

    /// The path as it is to be drawn: filled where it is, or its line, whose width is in
    /// the coordinates of now.
    fn outline(
        &mut self,
        id: NodeId,
        path: Option<Track>,
        even_odd: bool,
        line: bool,
    ) -> Option<Outline> {
        let d = self.canvases.all.get(&id)?;
        let matrix = d.state.matrix;
        let pen = line.then(|| d.state.pen.clone());
        let (steps, matrix) = match path {
            Some(p) => (p.steps, matrix),
            None if line => {
                let mut own = Track::default();
                own.add(&d.path.steps, &back(&matrix)?);
                (own.steps, matrix)
            }
            None => (Rc::clone(&d.path.steps), PLAIN),
        };
        Some(Outline {
            steps,
            matrix,
            even_odd,
            pen,
        })
    }

    fn words(&mut self, this: H<Ctx>, text: &str) -> R<Words> {
        let id = node_of(this).ok_or(rt::HostError::Stale)?;
        let s = self.state(this)?;
        let (font, spacing, direction) = (Rc::clone(&s.font), Rc::clone(&s.spacing), s.direction);
        let rtl = match direction {
            CanvasDirection::Ltr => false,
            CanvasDirection::Rtl => true,
            CanvasDirection::Inherit => {
                self.is_shown(id) && self.outside.computed(id, None, "direction") == "rtl"
            }
        };
        let text = text.replace(['\t', '\n', '\u{b}', '\u{c}', '\r'], " ");
        Ok(Words {
            text,
            font,
            spacing,
            rtl,
        })
    }

    fn write(
        &mut self,
        this: H<Ctx>,
        text: &str,
        (x, y): Point,
        most: Option<f64>,
        lines: bool,
    ) -> R<()> {
        let id = node_of(this).ok_or(rt::HostError::Stale)?;
        if !all_there(&[x, y]) || most.is_some_and(|m| m.is_nan() || m <= 0.) || text.is_empty() {
            return Ok(());
        }
        let words = self.words(this, text)?;
        let size = self.outside.measure(&words);
        let s = self.state(this)?;
        let (matrix, align, baseline) = (s.matrix, s.align, s.baseline);
        let pen = lines.then(|| s.pen.clone());
        let narrow = most.map_or(1., |m| if size.width > m { m / size.width } else { 1. });
        let wide = size.width * narrow;
        let left = match (align, words.rtl) {
            (CanvasTextAlign::Left, _)
            | (CanvasTextAlign::Start, false)
            | (CanvasTextAlign::End, true) => 0.,
            (CanvasTextAlign::Center, _) => wide / 2.,
            _ => wide,
        };
        let what = What::Words {
            words,
            at: (x - left, y + above(&size, baseline)),
            narrow,
            matrix,
            pen,
        };
        self.paint(id, what, lines);
        Ok(())
    }

    fn metrics(&self, this: H<TextMetrics>) -> R<Lettering> {
        match self.things.get(key(this)) {
            Some(Thing::Lettering(m)) => Ok(**m),
            _ => Err(rt::HostError::Stale),
        }
    }
}

/// A `TextMetrics`.
pub(crate) type Lettering = (Measured, CanvasTextAlign, CanvasTextBaseline);

/// How far the baseline is under what words are lined up by.
fn above(size: &Measured, by: CanvasTextBaseline) -> f64 {
    match by {
        CanvasTextBaseline::Top => size.ascent,
        CanvasTextBaseline::Hanging => size.size * 0.8,
        CanvasTextBaseline::Middle => (size.ascent - size.descent) / 2.,
        CanvasTextBaseline::Alphabetic => 0.,
        CanvasTextBaseline::Ideographic | CanvasTextBaseline::Bottom => -size.descent,
    }
}

pub(super) fn type_error<T>(why: &'static str) -> JsResult<T> {
    Err(JsNativeError::typ().with_message(why).into())
}

pub(super) fn fail<T>(ctx: &mut Context, name: &str, why: &str) -> JsResult<T> {
    Err(boa::dom_exception(ctx, name, why))
}

/// `canvas.getContext()`: the one for drawing in the plane. The others are not known here,
/// for which a page gets nothing.
pub(super) fn get_context(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLCanvasElement>,
    kind: &str,
    options: &JsValue,
) -> JsResult<JsValue> {
    if kind != "2d" {
        return Ok(JsValue::null());
    }
    let opaque = match options.as_object() {
        Some(o) => {
            let alpha = o.get(js_string!("alpha"), ctx)?;
            !alpha.is_undefined() && !alpha.to_boolean()
        }
        None => false,
    };
    let id = page.borrow().node(this);
    let id = id.map_err(|e| boa::host_error(ctx, e))?;
    page.borrow_mut().context_of(id, opaque);
    boa::wrap::<Page, Ctx>(ctx, "CanvasRenderingContext2D", Kind::Drawing.on(id))
}

/// The canvas that a context is of.
pub(super) fn canvas(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
) -> JsResult<JsValue> {
    let Some(id) = node_of(this) else {
        return Ok(JsValue::null());
    };
    if page.borrow().is_loose(id) {
        return boa::wrap::<Page, host::OffscreenCanvas>(ctx, "OffscreenCanvas", on(id));
    }
    boa::wrap::<Page, HTMLCanvasElement>(ctx, "HTMLCanvasElement", on(id))
}

pub(super) fn attributes(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
) -> JsResult<JsValue> {
    let opaque = page.borrow_mut().drawn(this).is_ok_and(|d| d.opaque);
    let all = Attribute::all();
    let mut o = ObjectInitializer::new(ctx);
    o.property(js_string!("alpha"), !opaque, all);
    o.property(js_string!("colorSpace"), js_string!("srgb"), all);
    o.property(js_string!("desynchronized"), false, all);
    o.property(js_string!("willReadFrequently"), false, all);
    Ok(o.build().into())
}

/// `fillStyle`, or `strokeStyle`.
pub(super) fn style(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    lines: bool,
) -> JsResult<JsValue> {
    let style = {
        let mut p = page.borrow_mut();
        let s = p.state(this);
        s.map(|s| {
            if lines {
                s.stroke.clone()
            } else {
                s.fill.clone()
            }
        })
    };
    match style.map_err(|e| boa::host_error(ctx, e))? {
        Style::Color(c) => Ok(JsString::from(color_text(c)).into()),
        Style::Gradient(g) => {
            let at = page.borrow_mut().things.add(Thing::Gradient(g));
            boa::wrap::<Page, CanvasGradient>(ctx, "CanvasGradient", from_key(at))
        }
        Style::Pattern(g) => {
            let at = page.borrow_mut().things.add(Thing::Pattern(g));
            boa::wrap::<Page, CanvasPattern>(ctx, "CanvasPattern", from_key(at))
        }
    }
}

pub(super) fn set_style(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    value: &JsValue,
    lines: bool,
) -> JsResult<()> {
    let mut new = None;
    if value.is_object() {
        for kind in ["CanvasGradient", "CanvasPattern"] {
            if let Some(at) = boa::handle_of::<Page>(ctx, value, kind)? {
                new = match page.borrow().things.get(at) {
                    Some(Thing::Gradient(g)) => Some(Style::Gradient(Rc::clone(g))),
                    Some(Thing::Pattern(p)) => Some(Style::Pattern(Rc::clone(p))),
                    _ => None,
                };
            }
        }
    }
    let mut p = page.borrow_mut();
    if new.is_none() {
        drop(p);
        let text = value.to_string(ctx)?.to_std_string_lossy();
        p = page.borrow_mut();
        new = p.color(this, &text).map(Style::Color);
    }
    // What is no colour changes nothing.
    if let (Some(new), Ok(s)) = (new, p.state(this)) {
        *(if lines { &mut s.stroke } else { &mut s.fill }) = new;
    }
    Ok(())
}

impl Page {
    fn color(&mut self, this: H<Ctx>, text: &str) -> Option<[u8; 4]> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("currentcolor") {
            let id = node_of(this)?;
            if !self.is_shown(id) {
                return Some(BLACK);
            }
            let own = self.outside.computed(id, None, "color");
            return self.outside.color(&own);
        }
        self.outside.color(text)
    }
}

/// A `Path2D` that was given, and whether anything was.
fn path_in(ctx: &mut Context, page: &Rc<RefCell<Page>>, v: &JsValue) -> JsResult<Option<Track>> {
    let at = boa::handle_of::<Page>(ctx, v, "Path2D")?;
    let p = page.borrow();
    Ok(at.and_then(|at| match p.things.get(at) {
        Some(Thing::Path(t)) => Some((**t).clone()),
        _ => None,
    }))
}

/// Which rule is asked for: whether it is the even-odd one.
fn rule_in(ctx: &mut Context, v: &JsValue) -> JsResult<bool> {
    if v.is_undefined() {
        return Ok(false);
    }
    match v.to_string(ctx)?.to_std_string_lossy().as_str() {
        "nonzero" => Ok(false),
        "evenodd" => Ok(true),
        _ => type_error("a rule is \"nonzero\" or \"evenodd\""),
    }
}

/// A path and a rule, or only a rule.
fn path_and_rule(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    path: &JsValue,
    rule: &JsValue,
) -> JsResult<(Option<Track>, bool)> {
    if path.is_object() {
        return match path_in(ctx, page, path)? {
            Some(t) => Ok((Some(t), rule_in(ctx, rule)?)),
            None => type_error("that is no Path2D"),
        };
    }
    Ok((None, rule_in(ctx, path)?))
}

pub(super) fn fill(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    path: &JsValue,
    rule: &JsValue,
) -> JsResult<()> {
    let (path, even_odd) = path_and_rule(ctx, page, path, rule)?;
    let mut p = page.borrow_mut();
    if let Some(id) = node_of(this)
        && let Some(o) = p.outline(id, path, even_odd, false)
    {
        p.paint(id, What::Shape(o), false);
    }
    Ok(())
}

pub(super) fn stroke(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    path: &JsValue,
) -> JsResult<()> {
    let (path, _) = path_and_rule(ctx, page, path, &JsValue::undefined())?;
    let mut p = page.borrow_mut();
    if let Some(id) = node_of(this)
        && let Some(o) = p.outline(id, path, false, true)
    {
        p.paint(id, What::Shape(o), true);
    }
    Ok(())
}

pub(super) fn clip(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    path: &JsValue,
    rule: &JsValue,
) -> JsResult<()> {
    let (path, even_odd) = path_and_rule(ctx, page, path, rule)?;
    let mut p = page.borrow_mut();
    if let Some(id) = node_of(this)
        && let Some(path) = p.outline(id, path, even_odd, false)
        && let Ok(s) = p.state(this)
    {
        s.clip = Some(Rc::new(Clip {
            path,
            within: s.clip.take(),
            made: RefCell::new(None),
        }));
    }
    Ok(())
}

/// `isPointInPath`, and `isPointInStroke`: a path or none, the point, and a rule.
pub(super) fn holds(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    data: &[JsValue],
    line: bool,
) -> JsResult<bool> {
    let (path, rest) = match data.split_first() {
        Some((first, rest)) if first.is_object() => match path_in(ctx, page, first)? {
            Some(t) => (Some(t), rest),
            None => return type_error("that is no Path2D"),
        },
        _ => (None, data),
    };
    let [x, y, rest @ ..] = rest else {
        return type_error("a point has two numbers");
    };
    let at = (x.to_number(ctx)?, y.to_number(ctx)?);
    let rule = rest.first().cloned().unwrap_or_default();
    let even_odd = !line && rule_in(ctx, &rule)?;
    let mut p = page.borrow_mut();
    if !all_there(&[at.0, at.1]) {
        return Ok(false);
    }
    let Some(o) = node_of(this).and_then(|id| p.outline(id, path, even_odd, line)) else {
        return Ok(false);
    };
    Ok(p.outside.holds(&o, at))
}

/// The matrix that `setTransform` is given: six numbers, or an object that has them.
pub(super) fn set_transform(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    given: &[JsValue],
) -> JsResult<()> {
    let new = match given {
        [a, b, c, d, e, f, ..] => {
            let mut out = PLAIN;
            for (o, v) in out.iter_mut().zip([a, b, c, d, e, f]) {
                *o = v.to_number(ctx)?;
            }
            out
        }
        [] => PLAIN,
        [one] => matrix_of(ctx, page, one)?.six(),
        _ => return type_error("a matrix has six numbers"),
    };
    if all_there(&new)
        && let Ok(s) = page.borrow_mut().state(this)
    {
        s.matrix = new;
    }
    Ok(())
}

/// Something to draw with: a picture, a canvas or a video. `None` when there is nothing to
/// be seen of it yet, which is no mistake.
pub(super) fn bits_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    v: &JsValue,
) -> JsResult<Option<Bits>> {
    if let Some(bitmap) = super::loose::bits_of(ctx, page, v)? {
        return match bitmap {
            Some(b) => Ok(Some(b)),
            None => fail(ctx, "InvalidStateError", "it is closed"),
        };
    }
    let at = match boa::handle_of::<Page>(ctx, v, "Element")? {
        None => boa::handle_of::<Page>(ctx, v, "OffscreenCanvas")?,
        at => at,
    };
    let Some((index, generation)) = at else {
        return type_error("that is nothing to draw with");
    };
    let id = node_id(index, generation);
    let found = id.map(|id| {
        let mut p = page.borrow_mut();
        let is = |name: &str| p.is_html(id, name);
        if is("canvas") {
            let (size, clean) = match p.canvases.all.get(&id) {
                Some(d) => (d.size, d.clean),
                None => (p.size_of_canvas(id), true),
            };
            if size.0 == 0 || size.1 == 0 {
                return Err("InvalidStateError");
            }
            // One without a context has nothing on it.
            return Ok(p.outside.bits(id).map(|b| Bits { clean, ..b }));
        }
        if is("img") || is("video") {
            return Ok(p.outside.bits(id));
        }
        Err("")
    });
    match found {
        Some(Ok(b)) => Ok(b),
        Some(Err(name)) if !name.is_empty() => fail(ctx, name, "it has no pixels"),
        _ => type_error("that is nothing to draw with"),
    }
}

pub(super) fn draw_image(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    image: &JsValue,
    at: &[f64],
) -> JsResult<()> {
    let of = bits_of(ctx, page, image)?;
    let whole = |b: &Bits| (f64::from(b.size.0), f64::from(b.size.1));
    let own = of.as_ref().map_or((0., 0.), whole);
    let (from, to) = match *at {
        [x, y] => ([0., 0., own.0, own.1], [x, y, own.0, own.1]),
        [x, y, w, h] => ([0., 0., own.0, own.1], [x, y, w, h]),
        [sx, sy, sw, sh, x, y, w, h] => ([sx, sy, sw, sh], [x, y, w, h]),
        _ => return type_error("a picture goes to a point or into a rectangle"),
    };
    let Some(of) = of.filter(|_| all_there(at) && from[2] != 0. && from[3] != 0.) else {
        return Ok(());
    };
    let mut p = page.borrow_mut();
    let Some(id) = node_of(this) else {
        return Ok(());
    };
    if let Ok(s) = p.state(this) {
        let what = What::Picture {
            of,
            from,
            to,
            matrix: s.matrix,
            smooth: s.smooth,
        };
        p.paint(id, what, false);
    }
    Ok(())
}

pub(super) fn create_pattern(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    image: &JsValue,
    repetition: &str,
) -> JsResult<JsValue> {
    let of = bits_of(ctx, page, image)?;
    let repeat = match repetition {
        "" | "repeat" => (true, true),
        "repeat-x" => (true, false),
        "repeat-y" => (false, true),
        "no-repeat" => (false, false),
        _ => return fail(ctx, "SyntaxError", "that is no way to repeat"),
    };
    let Some(of) = of else {
        return Ok(JsValue::null());
    };
    let pattern = Pattern {
        of,
        repeat,
        matrix: PLAIN,
    };
    let thing = Thing::Pattern(Rc::new(RefCell::new(pattern)));
    let at = page.borrow_mut().things.add(thing);
    boa::wrap::<Page, CanvasPattern>(ctx, "CanvasPattern", from_key(at))
}

pub(super) fn turn_pattern(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<CanvasPattern>,
    matrix: &JsValue,
) -> JsResult<()> {
    let m = matrix_of(ctx, page, matrix)?.six();
    if let Some(Thing::Pattern(p)) = page.borrow().things.get(key(this))
        && all_there(&m)
    {
        p.borrow_mut().matrix = m;
    }
    Ok(())
}

// -- pixels -----------------------------------------------------------------------------

/// How large a picture is, and its pixels.
pub(super) type Dots = ((u32, u32), Vec<u8>);

/// An `ImageData`.
pub(crate) struct Pixels {
    size: (u32, u32),
    /// The array that script has of them.
    pub data: u64,
}

fn new_pixels<T>(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    size: (u32, u32),
    data: &JsValue,
) -> JsResult<H<T>> {
    let data = boa::keep(ctx, data)?;
    let thing = Thing::Pixels(Pixels { size, data });
    Ok(from_key(page.borrow_mut().things.add(thing)))
}

fn array_of(ctx: &mut Context, bytes: Vec<u8>) -> JsResult<JsValue> {
    let buffer = JsArrayBuffer::from_byte_block(
        boa_engine::object::builtins::AlignedVec::from_iter(0, bytes),
        ctx,
    )?;
    Ok(JsUint8ClampedArray::from_array_buffer(buffer, ctx)?.into())
}

/// As many clear pixels, or as many as `bytes` are.
pub(super) fn picture(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    size: (u32, u32),
    bytes: Option<Vec<u8>>,
) -> JsResult<JsValue> {
    let n = u64::from(size.0) * u64::from(size.1);
    if n == 0 {
        return fail(ctx, "IndexSizeError", "a picture has at least one pixel");
    }
    if n > MOST_PIXELS {
        return Err(JsNativeError::range()
            .with_message("that is too many pixels")
            .into());
    }
    let bytes = bytes.unwrap_or_else(|| vec![0; n as usize * 4]);
    let data = array_of(ctx, bytes)?;
    let at = new_pixels::<ImageData>(ctx, page, size, &data)?;
    boa::wrap::<Page, ImageData>(ctx, "ImageData", at)
}

pub(super) fn count(ctx: &mut Context, v: &JsValue) -> JsResult<u32> {
    let n = v.to_number(ctx)?;
    if !(n.is_finite() && n.abs() <= f64::from(u32::MAX)) {
        return type_error("that is no size");
    }
    Ok(n.abs() as u32)
}

/// `new ImageData(width, height)`, or `new ImageData(data, width, height)`.
pub(super) fn new_image_data(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    given: &[JsValue],
) -> JsResult<H<ImageData>> {
    let [first, second, rest @ ..] = given else {
        return type_error("a picture needs a size");
    };
    let Some(array) = first.as_object() else {
        let size = (count(ctx, first)?, count(ctx, second)?);
        let made = picture(ctx, page, size, None)?;
        let at = boa::handle_of::<Page>(ctx, &made, "ImageData")?;
        return match at {
            Some(at) => Ok(from_key(at)),
            None => type_error("a picture needs a size"),
        };
    };
    let Ok(array) = JsUint8ClampedArray::from_object(array) else {
        return type_error("that is no Uint8ClampedArray");
    };
    let n = array.length(ctx)?;
    if n == 0 || n % 4 != 0 {
        return fail(ctx, "InvalidStateError", "a pixel has four numbers");
    }
    let width = count(ctx, second)?;
    let of = n / 4;
    if width == 0 || of % width as usize != 0 {
        return fail(ctx, "IndexSizeError", "the rows do not come out even");
    }
    let height = u32::try_from(of / width as usize).unwrap_or(u32::MAX);
    if let Some(h) = rest.first().filter(|h| !h.is_undefined())
        && count(ctx, h)? != height
    {
        return fail(ctx, "IndexSizeError", "there are not that many rows");
    }
    new_pixels(ctx, page, (width, height), &array.into())
}

/// How large an `ImageData` is, and what is in it. `None` for anything else.
pub(super) fn pixels_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    v: &JsValue,
) -> JsResult<Option<Dots>> {
    let Some(at) = boa::handle_of::<Page>(ctx, v, "ImageData")? else {
        return Ok(None);
    };
    let size = match page.borrow().things.get(at) {
        Some(Thing::Pixels(p)) => p.size,
        _ => return Ok(None),
    };
    let data = image_bytes(ctx, page, from_key(at))?;
    let bytes = boa::conv_bytes(ctx, &data, "BufferSource")?.0;
    let whole = bytes.len() as u64 == u64::from(size.0) * u64::from(size.1) * 4;
    if !whole {
        return fail(ctx, "InvalidStateError", "its pixels were given away");
    }
    Ok(Some((size, bytes)))
}

pub(super) fn image_bytes(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<ImageData>,
) -> JsResult<JsValue> {
    let data = match page.borrow().things.get(key(this)) {
        Some(Thing::Pixels(p)) => p.data,
        _ => return Ok(JsValue::undefined()),
    };
    boa::kept_value(ctx, data)
}

/// `createImageData`: of a size, or as large as another.
pub(super) fn create_image_data(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    wide: &JsValue,
    high: &JsValue,
) -> JsResult<JsValue> {
    if let Some(at) = boa::handle_of::<Page>(ctx, wide, "ImageData")? {
        let size = match page.borrow().things.get(at) {
            Some(Thing::Pixels(p)) => p.size,
            _ => (0, 0),
        };
        return picture(ctx, page, size, None);
    }
    let size = (count(ctx, wide)?, count(ctx, high)?);
    picture(ctx, page, size, None)
}

fn is_clean(ctx: &mut Context, page: &Rc<RefCell<Page>>, this: Option<NodeId>) -> JsResult<()> {
    let p = page.borrow();
    let clean = this
        .and_then(|id| p.canvases.all.get(&id))
        .is_none_or(|d| d.clean);
    drop(p);
    if clean {
        return Ok(());
    }
    fail(
        ctx,
        "SecurityError",
        "there is a picture of another site in the canvas",
    )
}

pub(super) fn get_image_data(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    [x, y, w, h]: [i32; 4],
) -> JsResult<JsValue> {
    let size = (w.unsigned_abs(), h.unsigned_abs());
    if size.0 == 0 || size.1 == 0 {
        return fail(ctx, "IndexSizeError", "a picture has at least one pixel");
    }
    is_clean(ctx, page, node_of(this))?;
    let n = u64::from(size.0) * u64::from(size.1);
    let bytes = (n <= MOST_PIXELS).then(|| {
        let at = (x.saturating_add(w.min(0)), y.saturating_add(h.min(0)));
        let mut p = page.borrow_mut();
        let found = node_of(this).and_then(|id| p.outside.read_board(id, at, size));
        found.unwrap_or_else(|| vec![0; n as usize * 4])
    });
    picture(ctx, page, size, bytes)
}

/// `putImageData(data, x, y)`, and only a part of it where one is given.
pub(super) fn put_image_data(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Ctx>,
    from: H<ImageData>,
    at: &[i32],
) -> JsResult<()> {
    let size = match page.borrow().things.get(key(from)) {
        Some(Thing::Pixels(p)) => p.size,
        _ => return Ok(()),
    };
    let whole = [0, 0, i64::from(size.0), i64::from(size.1)];
    let (x, y, part) = match *at {
        [x, y] => (x, y, whole),
        [x, y, left, top, w, h] => (x, y, [left, top, w, h].map(i64::from)),
        _ => return type_error("pixels go to a point, and a part of them is a rectangle"),
    };
    let [left, top, w, h] = part;
    let (left, w) = (left + w.min(0), w.abs());
    let (top, h) = (top + h.min(0), h.abs());
    let within = |v: i64, most: u32| u32::try_from(v.clamp(0, i64::from(most))).unwrap_or(0);
    let part = [
        within(left, size.0),
        within(top, size.1),
        within(left + w, size.0),
        within(top + h, size.1),
    ];
    let data = image_bytes(ctx, page, from)?;
    let bytes = boa::conv_bytes(ctx, &data, "BufferSource")?.0;
    let mut p = page.borrow_mut();
    if let Some(id) = node_of(this)
        && bytes.len() as u64 == u64::from(size.0) * u64::from(size.1) * 4
    {
        p.outside.write_board(id, (x, y), size.0, &bytes, part);
        p.outside.redrawn();
    }
    Ok(())
}

/// How good a JPEG file is wanted, from 1 to 100. Any other type comes out as PNG.
pub(super) fn quality_of(kind: &str, quality: &JsValue) -> Option<u8> {
    let given = quality.as_number().filter(|q| (0.0..=1.0).contains(q));
    kind.eq_ignore_ascii_case("image/jpeg")
        .then(|| (given.unwrap_or(0.92) * 100.0).round().max(1.0) as u8)
}

/// The type of the file that was made.
pub(super) fn type_of(jpeg: Option<u8>) -> &'static str {
    match jpeg {
        Some(_) => "image/jpeg",
        None => "image/png",
    }
}

/// The canvas as a file. `None` when it has no pixels.
pub(super) fn file(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLCanvasElement>,
    jpeg: Option<u8>,
) -> JsResult<Option<Vec<u8>>> {
    let id = page.borrow().node(this);
    let id = id.map_err(|e| boa::host_error(ctx, e))?;
    is_clean(ctx, page, Some(id))?;
    let mut p = page.borrow_mut();
    let size = p.size_of_canvas(id);
    Ok(p.outside.board_file(id, size, jpeg))
}

pub(super) fn to_data_url(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLCanvasElement>,
    kind: &str,
    quality: &JsValue,
) -> JsResult<String> {
    let jpeg = quality_of(kind, quality);
    Ok(match file(ctx, page, this, jpeg)? {
        Some(file) => format!(
            "data:{};base64,{}",
            type_of(jpeg),
            super::window::encode64(&file)
        ),
        None => "data:,".to_owned(),
    })
}

pub(super) fn to_blob(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLCanvasElement>,
    then: u64,
    kind: &str,
    quality: &JsValue,
) -> JsResult<()> {
    let Some(then) = boa::kept_value(ctx, then)?.as_object() else {
        return Ok(());
    };
    let jpeg = quality_of(kind, quality);
    let Some(file) = file(ctx, page, this, jpeg)? else {
        crate::runtime::tell_later(page, then, vec![JsValue::null()]);
        return Ok(());
    };
    let at = page.borrow_mut().new_blob(super::blob::Blob {
        bytes: file.into(),
        kind: type_of(jpeg).to_owned(),
        file: None,
    });
    let blob = boa::wrap::<Page, host::Blob>(ctx, "Blob", at)?;
    crate::runtime::tell_later(page, then, vec![blob]);
    Ok(())
}

// -- paths ------------------------------------------------------------------------------

/// The four corners of `roundRect`: a number, a point, or up to four of either.
fn radii(ctx: &mut Context, given: &JsValue) -> JsResult<Option<[Point; 4]>> {
    let one = |ctx: &mut Context, v: &JsValue| -> JsResult<Point> {
        let Some(o) = v.as_object() else {
            let r = v.to_number(ctx)?;
            return Ok((r, r));
        };
        let mut both = [0., 0.];
        for (slot, name) in both.iter_mut().zip(["x", "y"]) {
            let v = o.get(JsString::from(name), ctx)?;
            if !v.is_undefined() {
                *slot = v.to_number(ctx)?;
            }
        }
        Ok((both[0], both[1]))
    };
    let mut all = Vec::new();
    match given.as_object() {
        None if given.is_undefined() => all.push((0., 0.)),
        Some(o) if o.has_property(boa_engine::JsSymbol::iterator(), ctx)? => {
            for v in boa::iterate(ctx, given)? {
                all.push(one(ctx, &v)?);
            }
        }
        _ => all.push(one(ctx, given)?),
    }
    let four = match *all.as_slice() {
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return Err(range("there are one to four radii")),
    };
    if four.iter().any(|(a, b)| !all_there(&[*a, *b])) {
        return Ok(None);
    }
    if four.iter().any(|(a, b)| *a < 0. || *b < 0.) {
        return Err(range("a radius is not negative"));
    }
    Ok(Some(four))
}

fn range(why: &'static str) -> boa_engine::JsError {
    JsNativeError::range().with_message(why).into()
}

pub(super) fn round_rect<T>(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<T>,
    rect: [f64; 4],
    given: &JsValue,
) -> JsResult<()> {
    let Some(radii) = radii(ctx, given)? else {
        return Ok(());
    };
    if all_there(&rect) {
        let done = page
            .borrow_mut()
            .walk(this, |t, m| t.round_rect(m, rect, radii));
        done.map_err(|e| boa::host_error(ctx, e))?;
    }
    Ok(())
}

/// `new Path2D()`: empty, as another is, or as SVG writes one.
pub(super) fn new_path(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    from: &JsValue,
) -> JsResult<H<Path2D>> {
    let track = if from.is_undefined() {
        Track::default()
    } else if let Some(t) = path_in(ctx, page, from)? {
        t
    } else {
        let text = from.to_string(ctx)?.to_std_string_lossy();
        let steps = page.borrow_mut().outside.svg_path(&text);
        let mut t = Track::default();
        t.add(&steps, &PLAIN);
        t
    };
    let at = page.borrow_mut().things.add(Thing::Path(Box::new(track)));
    Ok(from_key(at))
}

pub(super) fn add_path(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Path2D>,
    path: H<Path2D>,
    matrix: &JsValue,
) -> JsResult<()> {
    let m = matrix_of(ctx, page, matrix)?.six();
    let mut p = page.borrow_mut();
    let steps = match p.things.get(key(path)) {
        Some(Thing::Path(t)) => Rc::clone(&t.steps),
        _ => return Ok(()),
    };
    if let Some(Thing::Path(t)) = p.things.get_mut(key(this))
        && all_there(&m)
    {
        t.add(&steps, &m);
    }
    Ok(())
}

macro_rules! paths {
    ($t:ident) => {
        fn close_path(&mut self, this: H<$t>) -> R<()> {
            self.walk(this, |t, _| t.close())
        }

        fn move_to(&mut self, this: H<$t>, x: f64, y: f64) -> R<()> {
            self.steps(this, &[x, y], |t, m| t.move_to(through(m, (x, y))))
        }

        fn line_to(&mut self, this: H<$t>, x: f64, y: f64) -> R<()> {
            self.steps(this, &[x, y], |t, m| t.line_to(through(m, (x, y))))
        }

        fn quadratic_curve_to(&mut self, this: H<$t>, a: f64, b: f64, x: f64, y: f64) -> R<()> {
            self.steps(this, &[a, b, x, y], |t, m| {
                t.quad_to(through(m, (a, b)), through(m, (x, y)));
            })
        }

        fn bezier_curve_to(
            &mut self,
            this: H<$t>,
            a: f64,
            b: f64,
            c: f64,
            d: f64,
            x: f64,
            y: f64,
        ) -> R<()> {
            self.steps(this, &[a, b, c, d, x, y], |t, m| {
                let to = |x, y| through(m, (x, y));
                t.curve_to(to(a, b), to(c, d), to(x, y));
            })
        }

        fn arc_to(&mut self, this: H<$t>, a: f64, b: f64, c: f64, d: f64, r: f64) -> R<()> {
            if r < 0. {
                return negative();
            }
            self.steps(this, &[a, b, c, d, r], |t, m| {
                t.arc_to(m, (a, b), (c, d), r);
            })
        }

        fn rect(&mut self, this: H<$t>, x: f64, y: f64, w: f64, h: f64) -> R<()> {
            self.steps(this, &[x, y, w, h], |t, m| t.rect(m, x, y, w, h))
        }

        fn arc(
            &mut self,
            this: H<$t>,
            x: f64,
            y: f64,
            r: f64,
            from: f64,
            to: f64,
            backwards: bool,
        ) -> R<()> {
            self.ellipse(this, x, y, r, r, 0., from, to, backwards)
        }

        fn ellipse(
            &mut self,
            this: H<$t>,
            x: f64,
            y: f64,
            rx: f64,
            ry: f64,
            turn: f64,
            from: f64,
            to: f64,
            backwards: bool,
        ) -> R<()> {
            if rx < 0. || ry < 0. {
                return negative();
            }
            self.steps(this, &[x, y, rx, ry, turn, from, to], |t, m| {
                t.round(m, (x, y), (rx, ry), turn, (from, to), backwards);
            })
        }
    };
}

fn negative<T>() -> R<T> {
    super::dom("IndexSizeError", "a radius is not negative")
}

impl Page {
    /// As [`Page::walk`], where all of these are numbers that there are.
    fn steps<T>(
        &mut self,
        this: H<T>,
        all: &[f64],
        f: impl FnOnce(&mut Track, &[f64; 6]),
    ) -> R<()> {
        if all_there(all) {
            return self.walk(this, f);
        }
        Ok(())
    }

    fn then_matrix(&mut self, this: H<Ctx>, m: [f64; 6]) -> R<()> {
        let s = self.state(this)?;
        if all_there(&m) {
            s.matrix = Matrix::flat(s.matrix).times(&Matrix::flat(m)).six();
        }
        Ok(())
    }

    fn rectangle(&mut self, this: H<Ctx>, rect: [f64; 4], pen: bool) -> Option<(NodeId, Outline)> {
        let [x, y, w, h] = rect;
        if !all_there(&rect) || (w == 0. && h == 0.) || (!pen && (w == 0. || h == 0.)) {
            return None;
        }
        let mut t = Track::default();
        t.rect(&PLAIN, x, y, w, h);
        let id = node_of(this)?;
        self.outline(id, Some(t), false, pen).map(|o| (id, o))
    }

    fn gradient(&mut self, way: Way) -> R<H<CanvasGradient>> {
        let g = Gradient {
            way,
            stops: Vec::new(),
        };
        let thing = Thing::Gradient(Rc::new(RefCell::new(g)));
        Ok(from_key(self.things.add(thing)))
    }
}

impl host::Path2DHost for Page {
    paths!(Path2D);
}

/// The members that hold a number, which nothing that is not one changes.
macro_rules! numbers {
    ($($get:ident $set:ident $($at:ident).+, $if:expr;)*) => {
        $(fn $get(&mut self, this: H<Ctx>) -> R<f64> {
            Ok(self.state(this)?.$($at).+)
        }

        fn $set(&mut self, this: H<Ctx>, value: f64) -> R<()> {
            let allowed: fn(f64) -> bool = $if;
            let s = self.state(this)?;
            if value.is_finite() && allowed(value) {
                s.$($at).+ = value;
            }
            Ok(())
        })*
    };
}

macro_rules! values {
    ($($get:ident $set:ident $t:ty, $($at:ident).+;)*) => {
        $(fn $get(&mut self, this: H<Ctx>) -> R<$t> {
            Ok(self.state(this)?.$($at).+)
        }

        fn $set(&mut self, this: H<Ctx>, value: $t) -> R<()> {
            self.state(this)?.$($at).+ = value;
            Ok(())
        })*
    };
}

impl host::CanvasRenderingContext2DHost for Page {
    paths!(CanvasRenderingContext2D);

    numbers! {
        global_alpha set_global_alpha alpha, |v| (0. ..=1.).contains(&v);
        shadow_blur set_shadow_blur shadow.blur, |v| v >= 0.;
        line_width set_line_width pen.width, |v| v > 0.;
        miter_limit set_miter_limit pen.miter, |v| v > 0.;
        line_dash_offset set_line_dash_offset pen.offset, |_| true;
    }

    values! {
        image_smoothing_enabled set_image_smoothing_enabled bool, smooth;
        image_smoothing_quality set_image_smoothing_quality ImageSmoothingQuality, quality;
        line_cap set_line_cap CanvasLineCap, pen.cap;
        line_join set_line_join CanvasLineJoin, pen.join;
        text_align set_text_align CanvasTextAlign, align;
        text_baseline set_text_baseline CanvasTextBaseline, baseline;
        direction set_direction CanvasDirection, direction;
    }

    fn save(&mut self, this: H<Ctx>) -> R<()> {
        let d = self.drawn(this)?;
        if d.saved.len() < MOST_SAVED {
            d.saved.push(d.state.clone());
        }
        Ok(())
    }

    fn restore(&mut self, this: H<Ctx>) -> R<()> {
        let d = self.drawn(this)?;
        if let Some(s) = d.saved.pop() {
            d.state = s;
        }
        Ok(())
    }

    fn reset(&mut self, this: H<Ctx>) -> R<()> {
        if let Some(id) = node_of(this) {
            self.canvas_resized(id);
        }
        Ok(())
    }

    fn is_context_lost(&mut self, _: H<Ctx>) -> R<bool> {
        Ok(false)
    }

    fn scale(&mut self, this: H<Ctx>, x: f64, y: f64) -> R<()> {
        self.then_matrix(this, [x, 0., 0., y, 0., 0.])
    }

    fn rotate(&mut self, this: H<Ctx>, angle: f64) -> R<()> {
        let (s, c) = angle.sin_cos();
        self.then_matrix(this, [c, s, -s, c, 0., 0.])
    }

    fn translate(&mut self, this: H<Ctx>, x: f64, y: f64) -> R<()> {
        self.then_matrix(this, [1., 0., 0., 1., x, y])
    }

    fn transform(&mut self, this: H<Ctx>, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> R<()> {
        self.then_matrix(this, [a, b, c, d, e, f])
    }

    fn get_transform(&mut self, this: H<Ctx>) -> R<H<host::DOMMatrix>> {
        let m = Matrix::flat(self.state(this)?.matrix);
        Ok(self.new_matrix(m))
    }

    fn reset_transform(&mut self, this: H<Ctx>) -> R<()> {
        self.state(this)?.matrix = PLAIN;
        Ok(())
    }

    fn global_composite_operation(&mut self, this: H<Ctx>) -> R<String> {
        Ok(self.state(this)?.op.to_string())
    }

    fn set_global_composite_operation(&mut self, this: H<Ctx>, value: String) -> R<()> {
        let s = self.state(this)?;
        if OPERATORS.contains(&value.as_str()) {
            s.op = value.into();
        }
        Ok(())
    }

    fn shadow_offset_x(&mut self, this: H<Ctx>) -> R<f64> {
        Ok(self.state(this)?.shadow.offset.0)
    }

    fn set_shadow_offset_x(&mut self, this: H<Ctx>, value: f64) -> R<()> {
        let s = self.state(this)?;
        if value.is_finite() {
            s.shadow.offset.0 = value;
        }
        Ok(())
    }

    fn shadow_offset_y(&mut self, this: H<Ctx>) -> R<f64> {
        Ok(self.state(this)?.shadow.offset.1)
    }

    fn set_shadow_offset_y(&mut self, this: H<Ctx>, value: f64) -> R<()> {
        let s = self.state(this)?;
        if value.is_finite() {
            s.shadow.offset.1 = value;
        }
        Ok(())
    }

    fn shadow_color(&mut self, this: H<Ctx>) -> R<String> {
        Ok(color_text(self.state(this)?.shadow.color))
    }

    fn set_shadow_color(&mut self, this: H<Ctx>, value: String) -> R<()> {
        if let Some(c) = self.color(this, &value) {
            self.state(this)?.shadow.color = c;
        }
        Ok(())
    }

    /// There are none here, and a page is told so by its staying what it is.
    fn filter(&mut self, _: H<Ctx>) -> R<String> {
        Ok("none".to_owned())
    }

    fn set_filter(&mut self, _: H<Ctx>, _: String) -> R<()> {
        Ok(())
    }

    fn create_linear_gradient(
        &mut self,
        _: H<Ctx>,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    ) -> R<H<CanvasGradient>> {
        self.gradient(Way::Linear([x0, y0, x1, y1]))
    }

    fn create_radial_gradient(
        &mut self,
        _: H<Ctx>,
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    ) -> R<H<CanvasGradient>> {
        if r0 < 0. || r1 < 0. {
            return negative();
        }
        self.gradient(Way::Circles([x0, y0, r0, x1, y1, r1]))
    }

    fn create_conic_gradient(
        &mut self,
        _: H<Ctx>,
        angle: f64,
        x: f64,
        y: f64,
    ) -> R<H<CanvasGradient>> {
        self.gradient(Way::Around([angle, x, y]))
    }

    fn clear_rect(&mut self, this: H<Ctx>, x: f64, y: f64, w: f64, h: f64) -> R<()> {
        if let Some((id, o)) = self.rectangle(this, [x, y, w, h], false) {
            self.paint(id, What::Clear(o), false);
        }
        Ok(())
    }

    fn fill_rect(&mut self, this: H<Ctx>, x: f64, y: f64, w: f64, h: f64) -> R<()> {
        if let Some((id, o)) = self.rectangle(this, [x, y, w, h], false) {
            self.paint(id, What::Shape(o), false);
        }
        Ok(())
    }

    fn stroke_rect(&mut self, this: H<Ctx>, x: f64, y: f64, w: f64, h: f64) -> R<()> {
        if let Some((id, o)) = self.rectangle(this, [x, y, w, h], true) {
            self.paint(id, What::Shape(o), true);
        }
        Ok(())
    }

    fn begin_path(&mut self, this: H<Ctx>) -> R<()> {
        self.drawn(this)?.path = Track::default();
        Ok(())
    }

    fn draw_focus_if_needed(&mut self, _: H<Ctx>, _: H<host::Element>) -> R<()> {
        Ok(())
    }

    fn fill_text(
        &mut self,
        this: H<Ctx>,
        text: String,
        x: f64,
        y: f64,
        most: Option<f64>,
    ) -> R<()> {
        self.write(this, &text, (x, y), most, false)
    }

    fn stroke_text(
        &mut self,
        this: H<Ctx>,
        text: String,
        x: f64,
        y: f64,
        most: Option<f64>,
    ) -> R<()> {
        self.write(this, &text, (x, y), most, true)
    }

    fn measure_text(&mut self, this: H<Ctx>, text: String) -> R<H<TextMetrics>> {
        let words = self.words(this, &text)?;
        let mut size = self.outside.measure(&words);
        let s = self.state(this)?;
        let (align, baseline) = (s.align, s.baseline);
        // The start of what is right to left is its right edge.
        let start = (align == CanvasTextAlign::Start) != words.rtl;
        let align = match align {
            CanvasTextAlign::Start | CanvasTextAlign::End if start => CanvasTextAlign::Left,
            CanvasTextAlign::Start | CanvasTextAlign::End => CanvasTextAlign::Right,
            other => other,
        };
        let left = match align {
            CanvasTextAlign::Center => size.width / 2.,
            CanvasTextAlign::Right => size.width,
            _ => 0.,
        };
        size.ink[0] += left;
        size.ink[2] -= left;
        let thing = Thing::Lettering(Box::new((size, align, baseline)));
        Ok(from_key(self.things.add(thing)))
    }

    fn set_line_dash(&mut self, this: H<Ctx>, mut segments: Vec<f64>) -> R<()> {
        if segments.iter().any(|v| !v.is_finite() || *v < 0.) {
            return Ok(());
        }
        if segments.len() % 2 == 1 {
            segments.extend_from_within(..);
        }
        self.state(this)?.pen.dashes = Rc::new(segments);
        Ok(())
    }

    fn get_line_dash(&mut self, this: H<Ctx>) -> R<Vec<f64>> {
        Ok(self.state(this)?.pen.dashes.to_vec())
    }

    fn font(&mut self, this: H<Ctx>) -> R<String> {
        Ok(self.state(this)?.font.to_string())
    }

    fn set_font(&mut self, this: H<Ctx>, value: String) -> R<()> {
        let known = self.canvases.fonts.get(&value).cloned();
        let font = known.unwrap_or_else(|| {
            let word = value.trim().to_ascii_lowercase();
            let global = ["", "inherit", "initial", "unset", "revert", "revert-layer"];
            let font = (!global.contains(&word.as_str()))
                .then(|| self.outside.style_with("", "font", &value, false))
                .flatten()
                .map(|css| Rc::<str>::from(self.outside.style_value(&css, "font").0))
                .filter(|f| !f.is_empty());
            if self.canvases.fonts.len() > 256 {
                self.canvases.fonts.clear();
            }
            self.canvases.fonts.insert(value, font.clone());
            font
        });
        if let Some(font) = font {
            self.state(this)?.font = font;
        }
        Ok(())
    }

    fn letter_spacing(&mut self, this: H<Ctx>) -> R<String> {
        Ok(self.state(this)?.spacing.to_string())
    }

    fn set_letter_spacing(&mut self, this: H<Ctx>, value: String) -> R<()> {
        let css = self.outside.style_with("", "letter-spacing", &value, false);
        if let Some(css) = css {
            let written = self.outside.style_value(&css, "letter-spacing").0;
            if written.ends_with(|c: char| c.is_ascii_alphabetic()) && written != "normal" {
                self.state(this)?.spacing = written.into();
            }
        }
        Ok(())
    }
}

impl host::CanvasGradientHost for Page {
    fn add_color_stop(&mut self, this: H<CanvasGradient>, offset: f64, color: String) -> R<()> {
        if !(0. ..=1.).contains(&offset) {
            return super::dom("IndexSizeError", "a stop is between 0 and 1");
        }
        let Some(color) = self.outside.color(&color) else {
            return super::dom("SyntaxError", "that is no colour");
        };
        if let Some(Thing::Gradient(g)) = self.things.get(key(this)) {
            let stops = &mut g.borrow_mut().stops;
            // After those that are as far on the way.
            let at = stops.partition_point(|s| s.0 <= offset);
            stops.insert(at, (offset, color));
        }
        Ok(())
    }
}

impl host::ImageDataHost for Page {
    fn width(&mut self, this: H<ImageData>) -> R<u32> {
        match self.things.get(key(this)) {
            Some(Thing::Pixels(p)) => Ok(p.size.0),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn height(&mut self, this: H<ImageData>) -> R<u32> {
        match self.things.get(key(this)) {
            Some(Thing::Pixels(p)) => Ok(p.size.1),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn color_space(&mut self, _: H<ImageData>) -> R<String> {
        Ok("srgb".to_owned())
    }
}

/// How far a line of `TextMetrics` is above what the words are lined up by.
macro_rules! lettering {
    ($($name:ident |$m:ident, $up:ident| $e:expr;)*) => {
        impl host::TextMetricsHost for Page {
            $(fn $name(&mut self, this: H<TextMetrics>) -> R<f64> {
                let ($m, _, baseline) = self.metrics(this)?;
                let $up = above(&$m, baseline);
                Ok($e)
            })*
        }
    };
}

lettering! {
    width |m, _up| m.width;
    actual_bounding_box_left |m, _up| m.ink[0];
    actual_bounding_box_right |m, _up| m.ink[2];
    font_bounding_box_ascent |m, up| m.ascent - up;
    font_bounding_box_descent |m, up| m.descent + up;
    actual_bounding_box_ascent |m, up| m.ink[1] - up;
    actual_bounding_box_descent |m, up| m.ink[3] + up;
    em_height_ascent |m, up| m.size * m.ascent / (m.ascent + m.descent).max(1e-9) - up;
    em_height_descent |m, up| m.size * m.descent / (m.ascent + m.descent).max(1e-9) + up;
    hanging_baseline |m, up| m.size * 0.8 - up;
    alphabetic_baseline |_m, up| -up;
    ideographic_baseline |m, up| -m.descent - up;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn ends(t: &Track) -> Point {
        t.at.unwrap()
    }

    fn near(a: Point, b: Point) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn arcs_go_the_way_they_are_told() {
        use std::f64::consts::{FRAC_PI_2, PI, TAU};
        let round = |from, to, back| {
            let mut t = Track::default();
            t.round(&PLAIN, (0., 0.), (1., 1.), 0., (from, to), back);
            let curves = t.steps.iter().filter(|s| matches!(s, Step::Curve(..)));
            (curves.count(), ends(&t))
        };
        assert_eq!(round(0., FRAC_PI_2, false).0, 1);
        assert_eq!(round(0., FRAC_PI_2, true).0, 3);
        assert_eq!(round(0., TAU, false).0, 4);
        assert_eq!(round(0., -TAU, true).0, 4);
        assert_eq!(round(0., 9. * PI, false).0, 4);
        assert_eq!(round(1., 1., false).0, 0);
        assert!(near(round(0., PI, false).1, (-1., 0.)));
        assert!(near(round(0., PI, true).1, (-1., 0.)));
    }

    #[test]
    fn a_corner_is_rounded_by_arc_to() {
        let mut t = Track::default();
        t.move_to((0., 0.));
        t.arc_to(&PLAIN, (10., 0.), (10., 10.), 4.);
        assert!(matches!(t.steps[1], Step::Line(p) if near(p, (6., 0.))));
        assert!(near(ends(&t), (10., 4.)));
        // A straight line has no corner.
        t.arc_to(&PLAIN, (10., 8.), (10., 20.), 4.);
        assert!(near(ends(&t), (10., 8.)));
        // Moved and scaled, it goes on from where the path is.
        let m = [2., 0., 0., 2., 5., 5.];
        let mut t = Track::default();
        t.move_to(through(&m, (0., 0.)));
        t.arc_to(&m, (10., 0.), (10., -10.), 4.);
        assert!(near(ends(&t), through(&m, (10., -4.))));
    }

    #[test]
    fn colours_are_written_as_the_standard_has_it() {
        assert_eq!(color_text([255, 0, 16, 255]), "#ff0010");
        assert_eq!(color_text([1, 2, 3, 128]), "rgba(1, 2, 3, 0.5)");
        assert_eq!(color_text([1, 2, 3, 0]), "rgba(1, 2, 3, 0)");
        assert_eq!(color_text([0, 0, 0, 1]), "rgba(0, 0, 0, 0.004)");
    }

    #[test]
    fn a_matrix_and_back() {
        let m = [2., 1., -1., 3., 10., -4.];
        let b = back(&m).unwrap();
        assert!(near(through(&b, through(&m, (7., 9.))), (7., 9.)));
        assert!(back(&[1., 2., 2., 4., 0., 0.]).is_none());
    }
}
