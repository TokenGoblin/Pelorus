//! What the page's scripts draw on its canvases (ADR 069): here are the pixels, and the
//! pictures and fonts that they are drawn with. `px_script` keeps what a script has set and
//! hands over one drawing after the other, in f64; this rounds it to the fixed-point
//! numbers that [`px_paint::board`] reckons in, so that a drawing looks the same on every
//! computer.
//!
//! # What a page can learn
//!
//! It can read back what it drew, which other browsers let it tell computers apart by. Here
//! the shapes and pictures come out the same everywhere, and words are in the page's own
//! fonts and the bundled ones ([`px_layout::words`]). A character that none of those has is
//! drawn in whatever font of this computer has it, and then the page reads nothing.
//!
//! # Limits
//!
//! All the canvases of a page have [`MOST_BYTES`] between them, and one that does not fit
//! has no pixels: what is drawn on it goes nowhere, as HTML has it for one that is too
//! large.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use px_dom::NodeId;
use px_image::vector::{Cap, Join, Mat, P, Q, Seg, StrokeStyle, TWO_PI, p, parse_path};
use px_layout::fontset::{self, with_page_fonts};
use px_layout::text::{TextStyle, font_of};
use px_layout::words;
use px_paint::ImageData;
use px_paint::board::{Board, How, Ink, Op, Pen, Shadow, Shape, Tile, stops};
use px_script::canvas::{self, Bits, Drawing, Easel, Measured, Outline, Step, What, Words};
use px_text::glyf::PathCmd;

use crate::images::{candidates, halved};
use crate::live::Live;
use crate::run::Around;

/// Most bytes of pixels that all canvases of a page have.
const MOST_BYTES: usize = 256 << 20;
/// Most words whose glyphs are kept, and most fonts.
const MOST_WORDS: usize = 1024;
/// Most smaller copies of pictures that are kept.
const MOST_SMALLER: usize = 16;

type Six = [f64; 6];

/// A canvas, and what it shows.
pub(crate) type Shown = (NodeId, Arc<ImageData>);

struct Drawn {
    /// None when it has no pixels, or there was no room.
    board: Option<Board>,
    opaque: bool,
    /// There is something on it that another computer would draw otherwise, so a page that
    /// reads it finds it clear.
    ours: bool,
    /// What it shows, made when it is asked for.
    picture: Option<Arc<ImageData>>,
}

impl Drawn {
    /// `ours` when what is drawn would look otherwise on another computer.
    fn draw(&mut self, d: &Drawing, shape: &Ready, ink: &Ink, ours: bool) {
        let Some(board) = &mut self.board else {
            return;
        };
        self.picture = None;
        let from = match (&d.what, &d.ink) {
            (What::Picture { of, .. }, _) | (_, canvas::Ink::Tile { of, .. }) => {
                of.of.downcast_ref::<Source>()
            }
            _ => None,
        };
        self.ours |= ours || from.is_some_and(|s| s.ours);
        let clip = d.clip.as_ref().map(|c| clip_of(board, c));
        let how = How {
            alpha: byte(d.alpha),
            op: Op::named(&d.op).unwrap_or_default(),
            clip,
            shadow: d.shadow.map(|s| Shadow {
                color: s.color,
                blur: q(s.blur),
                offset: (q(s.offset.0), q(s.offset.1)),
            }),
        };
        match d.what {
            What::Clear(_) => board.clear(&shape.shape(), how.clip),
            _ => board.draw(&shape.shape(), ink, &how),
        }
    }
}

/// Words as they are drawn, in px from where the baseline starts.
#[derive(Default)]
struct Written {
    size: Measured,
    path: Vec<Step>,
    ours: bool,
}

/// What a drawing takes a picture from.
struct Source {
    picture: Arc<ImageData>,
    ours: bool,
}

fn bits(picture: Arc<ImageData>, ours: bool) -> Bits {
    Bits {
        size: picture.natural,
        clean: true,
        of: Rc::new(Source { picture, ours }),
    }
}

#[derive(Default)]
pub(crate) struct Boards {
    all: HashMap<NodeId, Drawn>,
    /// Which have been drawn on since the page was laid out or last shown.
    pub touched: bool,
    words: HashMap<Words, Rc<Written>>,
    styles: HashMap<(Rc<str>, Rc<str>), Option<TextStyle>>,
    /// The fonts that those were found among.
    fonts: (usize, u64),
    smaller: Vec<(Arc<ImageData>, u32, Arc<ImageData>)>,
}

impl Boards {
    fn put(&mut self, node: NodeId, (w, h): (u32, u32), opaque: bool) {
        self.all.remove(&node);
        let taken: usize = self
            .all
            .values()
            .filter_map(|d| Some(d.board.as_ref()?.bytes()))
            .sum();
        let wants = u64::from(w) * u64::from(h) * 4;
        let room = MOST_BYTES.saturating_sub(taken) as u64;
        let board = (wants <= room).then(|| Board::new(w, h)).flatten();
        let drawn = Drawn {
            board,
            opaque,
            ours: false,
            picture: None,
        };
        self.all.insert(node, drawn);
    }

    /// What this canvas shows. None when it has no context, or no pixels.
    pub fn picture(&mut self, node: NodeId) -> Option<Arc<ImageData>> {
        let d = self.all.get_mut(&node)?;
        if d.picture.is_none() {
            let mut picture = d.board.as_ref()?.picture();
            if d.opaque {
                fill_up(&mut picture.rgba);
            }
            d.picture = Some(Arc::new(picture));
        }
        d.picture.clone()
    }

    /// What each of them shows.
    pub fn shown(&mut self) -> Vec<Shown> {
        self.shown_of(|_| true)
    }

    fn shown_of(&mut self, which: impl Fn(NodeId) -> bool) -> Vec<Shown> {
        let all: Vec<NodeId> = self.all.keys().copied().filter(|n| which(*n)).collect();
        let mut out = Vec::with_capacity(all.len());
        for node in all {
            out.extend(self.picture(node).map(|p| (node, p)));
        }
        out
    }

    fn draw(&mut self, node: NodeId, d: &Drawing) {
        let written = match &d.what {
            What::Words { words, .. } => Some(self.written(words)),
            _ => None,
        };
        let shape = shape_of(d, written.as_deref());
        let Some(ink) = self.ink(d) else { return };
        if let Some(drawn) = self.all.get_mut(&node) {
            drawn.draw(d, &shape, &ink, written.is_some_and(|w| w.ours));
        }
    }

    /// What comes of a drawing where there was nothing.
    fn drawn(&mut self, (w, h): (u32, u32), d: &Drawing) -> Option<Bits> {
        let ink = self.ink(d)?;
        let mut drawn = Drawn {
            board: Some(Board::new(w, h)?),
            opaque: false,
            ours: false,
            picture: None,
        };
        drawn.draw(d, &shape_of(d, None), &ink, false);
        let picture = Arc::new(drawn.board?.picture());
        Some(bits(picture, drawn.ours))
    }

    /// `None` when nothing comes of it.
    fn ink(&mut self, d: &Drawing) -> Option<Ink> {
        if let What::Picture {
            of,
            from,
            to,
            matrix,
            smooth,
        } = &d.what
        {
            let (from, to) = (upright(*from), upright(*to));
            let by = (from[2] / to[2], from[3] / to[3]);
            let into = [
                by.0,
                0.,
                0.,
                by.1,
                from[0] - to[0] * by.0,
                from[1] - to[1] * by.1,
            ];
            let inv = times(&into, &back(matrix)?);
            return self.tile(of, &inv, from, (false, false), *smooth);
        }
        let ways = |s: &canvas::Stops| s.iter().map(|(at, c)| (q(*at), *c)).collect::<Vec<_>>();
        let inv = || back(&d.matrix).map(|m| mat(&m));
        let around = |s: &canvas::Stops| Some(stops(ways(s), Default::default(), inv()?));
        Some(match &d.ink {
            canvas::Ink::Color(c) => Ink::Flat(*c),
            canvas::Ink::Linear([x0, y0, x1, y1], s) => {
                if (x0, y0) == (x1, y1) {
                    return None;
                }
                let line = (at((*x0, *y0)), at((*x1, *y1)));
                let of = stops(ways(s), line, inv()?);
                Ink::Linear(of)
            }
            canvas::Ink::Circles([x0, y0, r0, x1, y1, r1], s) => {
                if (x0, y0, r0) == (x1, y1, r1) {
                    return None;
                }
                Ink::Circles {
                    from: (at((*x0, *y0)), q(*r0)),
                    to: (at((*x1, *y1)), q(*r1)),
                    of: around(s)?,
                }
            }
            canvas::Ink::Around([angle, x, y], s) => Ink::Around {
                at: at((*x, *y)),
                from: (angle.rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU
                    * TWO_PI as f64) as i64,
                of: around(s)?,
            },
            canvas::Ink::Tile { of, repeat, matrix } => {
                let inv = back(&times(&d.matrix, matrix))?;
                let whole = [0., 0., f64::from(of.size.0), f64::from(of.size.1)];
                return self.tile(of, &inv, whole, *repeat, true);
            }
        })
    }

    /// A part of a picture; `inv` leads from the pixels to its own px.
    fn tile(
        &mut self,
        of: &Bits,
        inv: &Six,
        part: [f64; 4],
        repeat: (bool, bool),
        smooth: bool,
    ) -> Option<Ink> {
        let mut picture = Arc::clone(&of.of.downcast_ref::<Source>()?.picture);
        // Much smaller than it is, every pixel of it counts and not only four.
        let over = |x: f64, y: f64| x.hypot(y);
        let shrunk = over(inv[0], inv[1]).min(over(inv[2], inv[3]));
        let kept = f64::from(picture.width) / f64::from(of.size.0.max(1));
        let halvings = (shrunk * kept).log2().floor().clamp(0., 12.) as u32;
        if smooth && halvings > 0 {
            picture = self.smaller(&picture, halvings);
        }
        let by = (
            f64::from(picture.width) / f64::from(of.size.0.max(1)),
            f64::from(picture.height) / f64::from(of.size.1.max(1)),
        );
        let inv = mat(&times(&[by.0, 0., 0., by.1, 0., 0.], inv));
        let whole = (i64::from(picture.width), i64::from(picture.height));
        let [x, y, w, h] = part;
        let low = |v: f64, by: f64| (v * by).floor().max(0.) as i64;
        let high = |v: f64, by: f64, most: i64| ((v * by).ceil() as i64).min(most);
        let part = [
            low(x, by.0),
            low(y, by.1),
            high(x + w, by.0, whole.0),
            high(y + h, by.1, whole.1),
        ];
        if part[0] >= part[2] || part[1] >= part[3] {
            return None;
        }
        Some(Ink::Tile(Tile {
            picture,
            inv,
            part,
            repeat,
            smooth,
        }))
    }

    fn smaller(&mut self, of: &Arc<ImageData>, times: u32) -> Arc<ImageData> {
        let had = self
            .smaller
            .iter()
            .find(|(o, t, _)| Arc::ptr_eq(o, of) && *t == times);
        if let Some((_, _, small)) = had {
            return Arc::clone(small);
        }
        let mut small = Arc::clone(of);
        for _ in 0..times {
            if small.width.max(small.height) > 1 {
                small = Arc::new(halved(&small));
            }
        }
        if self.smaller.len() >= MOST_SMALLER {
            self.smaller.remove(0);
        }
        self.smaller
            .push((Arc::clone(of), times, Arc::clone(&small)));
        small
    }

    /// Whether the fonts are others than they were, for which all is to be done again.
    fn know_fonts(&mut self, page: &Arc<fontset::PageFonts>) {
        let now = (Arc::as_ptr(page).addr(), fontset::changes());
        if self.fonts != now {
            self.fonts = now;
            self.styles.clear();
            self.words.clear();
        }
    }

    fn written(&mut self, words: &Words) -> Rc<Written> {
        if let Some(had) = self.words.get(words) {
            return Rc::clone(had);
        }
        let key = (Rc::clone(&words.font), Rc::clone(&words.spacing));
        if self.styles.len() >= MOST_WORDS {
            self.styles.clear();
        }
        let style = *self
            .styles
            .entry(key)
            .or_insert_with_key(|(font, spacing)| words::style_of(font, spacing));
        let written = Rc::new(
            style
                .map(|s| write(&words.text, s, words.rtl))
                .unwrap_or_default(),
        );
        if self.words.len() >= MOST_WORDS {
            self.words.clear();
        }
        self.words.insert(words.clone(), Rc::clone(&written));
        written
    }
}

/// Nothing is to be seen through it: what is there lies on black.
fn fill_up(rgba: &mut [u8]) {
    for [r, g, b, a] in rgba.as_chunks_mut::<4>().0 {
        for c in [r, g, b] {
            *c = (u32::from(*c) * u32::from(*a) / 255) as u8;
        }
        *a = 255;
    }
}

fn q(v: f64) -> Q {
    Q::sat((v * 65536.0).round() as i128)
}

fn at((x, y): (f64, f64)) -> P {
    p(q(x), q(y))
}

fn mat(m: &Six) -> Mat {
    let [a, b, c, d, e, f] = m.map(q);
    Mat { a, b, c, d, e, f }
}

fn byte(alpha: f64) -> u8 {
    (alpha.clamp(0., 1.) * 255.).round() as u8
}

/// First `n` and then `m`.
fn times(m: &Six, n: &Six) -> Six {
    let [a, b, c, d, e, f] = *m;
    let to = |x: f64, y: f64| (a * x + c * y, b * x + d * y);
    let (one, two, off) = (to(n[0], n[1]), to(n[2], n[3]), to(n[4], n[5]));
    [one.0, one.1, two.0, two.1, off.0 + e, off.1 + f]
}

/// The other way around, if there is one.
fn back(m: &Six) -> Option<Six> {
    let [a, b, c, d, e, f] = *m;
    let det = a * d - b * c;
    if det == 0. || !det.is_finite() {
        return None;
    }
    let (a2, b2, c2, d2) = (d / det, -b / det, -c / det, a / det);
    Some([a2, b2, c2, d2, -(a2 * e + c2 * f), -(b2 * e + d2 * f)])
}

/// The same rectangle, with a width and a height that are not negative.
fn upright([x, y, w, h]: [f64; 4]) -> [f64; 4] {
    [x + w.min(0.), y + h.min(0.), w.abs(), h.abs()]
}

/// A path in the numbers of the board, and what it takes to draw it.
struct Ready {
    path: Vec<Seg>,
    matrix: Mat,
    even_odd: bool,
    pen: Option<Pen>,
}

impl Ready {
    fn shape(&self) -> Shape<'_> {
        Shape {
            path: &self.path,
            matrix: self.matrix,
            even_odd: self.even_odd,
            pen: self.pen.as_ref(),
        }
    }
}

fn path_through(steps: &[Step], m: &Six) -> Vec<Seg> {
    let [a, b, c, d, e, f] = *m;
    let to = |(x, y): (f64, f64)| at((a * x + c * y + e, b * x + d * y + f));
    let seg = |s: &Step| match *s {
        Step::Move(p) => Seg::M(to(p)),
        Step::Line(p) => Seg::L(to(p)),
        Step::Curve(a, b, p) => Seg::C(to(a), to(b), to(p)),
        Step::Close => Seg::Z,
    };
    steps.iter().map(seg).collect()
}

/// A path that goes through a matrix. Where the matrix leaves the shape of a pen as it is,
/// all is reckoned in pixels, which loses the least; else the pen has to go through it.
fn ready(steps: &[Step], m: &Six, even_odd: bool, pen: Option<&canvas::Pen>) -> Ready {
    let [a, b, c, d, ..] = *m;
    let long = a.hypot(b);
    let near = |x: f64, y: f64| (x - y).abs() <= long * 1e-6;
    let even = near(a, d) && near(b, -c) || near(a, -d) && near(b, c);
    let in_pixels = pen.is_none() || even;
    let by = if in_pixels { long } else { 1. };
    let one = [1., 0., 0., 1., 0., 0.];
    let (within, matrix) = if in_pixels { (m, &one) } else { (&one, m) };
    Ready {
        path: path_through(steps, within),
        matrix: mat(matrix),
        even_odd,
        pen: pen.map(|pen| Pen {
            style: StrokeStyle {
                width: q(pen.width * by),
                cap: match pen.cap {
                    canvas::Cap::Butt => Cap::Butt,
                    canvas::Cap::Round => Cap::Round,
                    canvas::Cap::Square => Cap::Square,
                },
                join: match pen.join {
                    canvas::Join::Miter => Join::Miter,
                    canvas::Join::Round => Join::Round,
                    canvas::Join::Bevel => Join::Bevel,
                },
                miter_limit: q(pen.miter),
            },
            dashes: pen.dashes.iter().map(|d| q(d * by)).collect(),
            offset: q(pen.offset * by),
        }),
    }
}

fn outlined(o: &Outline) -> Ready {
    ready(&o.steps, &o.matrix, o.even_odd, o.pen.as_ref())
}

fn shape_of(d: &Drawing, written: Option<&Written>) -> Ready {
    match &d.what {
        What::Shape(o) | What::Clear(o) => outlined(o),
        What::Words {
            at,
            narrow,
            matrix,
            pen,
            ..
        } => {
            let steps = written.map_or(&[][..], |w| &w.path);
            let there = times(matrix, &[*narrow, 0., 0., 1., at.0, at.1]);
            ready(steps, &there, false, pen.as_ref())
        }
        What::Picture {
            of,
            from,
            to,
            matrix,
            ..
        } => {
            // Only as far as there is a picture.
            let (f, t) = (upright(*from), upright(*to));
            let own = (f64::from(of.size.0), f64::from(of.size.1));
            let along = |at: f64, long: f64, most: f64, to: f64, wide: f64| {
                let (a, b) = (at.clamp(0., most), (at + long).clamp(0., most));
                (to + (a - at) * wide / long, to + (b - at) * wide / long)
            };
            let (x0, x1) = along(f[0], f[2], own.0, t[0], t[2]);
            let (y0, y1) = along(f[1], f[3], own.1, t[1], t[3]);
            let steps = [
                Step::Move((x0, y0)),
                Step::Line((x1, y0)),
                Step::Line((x1, y1)),
                Step::Line((x0, y1)),
                Step::Close,
            ];
            ready(&steps, matrix, false, None)
        }
    }
}

/// What a clip comes to in pixels, worked out once.
fn clip_of(board: &Board, clip: &canvas::Clip) -> Rc<[u8]> {
    // From the outside in, and not by calling itself: there may be thousands.
    let mut todo = vec![clip];
    let mut within: Option<Rc<[u8]>> = None;
    while let Some(outer) = todo.last().and_then(|c| c.within.as_deref()) {
        if let Some(made) = outer.made.borrow().as_ref() {
            within = Some(Rc::clone(made));
            break;
        }
        todo.push(outer);
    }
    if let Some(made) = clip.made.borrow().as_ref() {
        return Rc::clone(made);
    }
    for c in todo.into_iter().rev() {
        let made = board.clip(&outlined(&c.path).shape(), within.as_deref());
        *c.made.borrow_mut() = Some(Rc::clone(&made));
        within = Some(made);
    }
    within.unwrap_or_default()
}

fn write(text: &str, style: TextStyle, rtl: bool) -> Written {
    let style = TextStyle { rtl, ..style };
    let line = words::set(text, style);
    let px = |v: px_layout::geom::Au| f64::from(v.0) / 60.;
    let mut out = Written {
        ours: line.found,
        ..Written::default()
    };
    let mut ink: Option<[f64; 4]> = None;
    for g in &line.glyphs {
        let Some(font) = font_of(g.font) else {
            continue;
        };
        let Some(outline) = u16::try_from(g.id)
            .ok()
            .and_then(|id| font.outline(id).ok())
        else {
            continue;
        };
        let by = px(style.size) / f64::from(font.units_per_em().max(1));
        let (x, y) = (px(g.x), px(g.y));
        let to = |p: px_text::glyf::Pt| (x + f64::from(p.x) * by, y - f64::from(p.y) * by);
        let mut now = (0., 0.);
        for c in &outline.commands {
            out.path.push(match *c {
                PathCmd::MoveTo(p) => {
                    now = to(p);
                    Step::Move(now)
                }
                PathCmd::LineTo(p) => {
                    now = to(p);
                    Step::Line(now)
                }
                PathCmd::QuadTo(m, p) => {
                    let (m, end) = (to(m), to(p));
                    let near =
                        |a: (f64, f64)| (a.0 + (m.0 - a.0) * 2. / 3., a.1 + (m.1 - a.1) * 2. / 3.);
                    let step = Step::Curve(near(now), near(end), end);
                    now = end;
                    step
                }
                PathCmd::Close => Step::Close,
            });
        }
        if let Some((x0, y0, x1, y1)) = outline.bounds() {
            let ((l, b), (r, t)) = (
                (x + f64::from(x0) * by, y - f64::from(y0) * by),
                (x + f64::from(x1) * by, y - f64::from(y1) * by),
            );
            ink = Some(match ink {
                None => [l, t, r, b],
                Some([a, c, d, e]) => [a.min(l), c.min(t), d.max(r), e.max(b)],
            });
        }
    }
    let [l, t, r, b] = ink.unwrap_or_default();
    let m = style.metrics();
    out.size = Measured {
        width: px(line.width),
        ascent: px(m.ascent),
        descent: px(m.descent),
        ink: [-l, -t, r, b],
        size: px(style.size),
    };
    out
}

impl Around {
    /// With the canvases of the page, among its fonts.
    fn boards<R>(&self, otherwise: R, f: impl FnOnce(&mut Boards) -> R) -> R {
        self.page(otherwise, |p| {
            let fonts = Arc::clone(&p.res.fonts);
            p.boards.know_fonts(&fonts);
            let boards = &mut p.boards;
            with_page_fonts(fonts, || f(boards))
        })
    }
}

impl Live {
    /// Show what was drawn on the canvases since the page was laid out. They are as large
    /// as they were, or it would have to be laid out again.
    pub fn show_boards(&mut self) {
        if !std::mem::take(&mut self.boards.touched) {
            return;
        }
        let Some(laid) = &mut self.laid else { return };
        if let Some(page) = self.page {
            self.ahead.forget(page);
        }
        // Scripts draw on canvases that are in no page as well, to take them for others.
        let seen = |n: NodeId| {
            let arena = &laid.kept.arena;
            arena.on_the_way(n).last() == Some(arena.document())
        };
        let shown = self.boards.shown_of(seen);
        if shown.is_empty() {
            return;
        }
        let mut all = true;
        for (node, now) in shown {
            all &= laid.show_board(node, &now);
        }
        self.dirty = true;
        if !all {
            self.restyle();
        }
    }
}

impl Easel for Around {
    fn new_board(&mut self, node: NodeId, size: (u32, u32), opaque: bool) {
        self.page((), |p| p.boards.put(node, size, opaque));
    }

    fn drop_board(&mut self, node: NodeId) {
        self.page((), |p| {
            p.boards.all.remove(&node);
        });
    }

    fn draw(&mut self, node: NodeId, drawing: &Drawing) {
        self.boards((), |b| b.draw(node, drawing));
    }

    fn redrawn(&mut self) {
        self.page((), |p| p.boards.touched = true);
    }

    fn read_board(&mut self, node: NodeId, at: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>> {
        self.page(None, |p| {
            let d = p.boards.all.get(&node)?;
            let at = (i64::from(at.0), i64::from(at.1));
            let board = d.board.as_ref()?;
            if d.ours {
                return None;
            }
            let mut out = board.read(at, size);
            if d.opaque {
                fill_up(&mut out);
            }
            Some(out)
        })
    }

    fn write_board(
        &mut self,
        node: NodeId,
        at: (i32, i32),
        width: u32,
        pixels: &[u8],
        part: [u32; 4],
    ) {
        self.page((), |p| {
            if let Some(d) = p.boards.all.get_mut(&node)
                && let Some(board) = &mut d.board
            {
                d.picture = None;
                let at = (i64::from(at.0), i64::from(at.1));
                board.write(at, width as usize, pixels, part.map(|v| v as usize));
            }
        });
    }

    fn board_file(&mut self, node: NodeId, size: (u32, u32), jpeg: Option<u8>) -> Option<Vec<u8>> {
        let file = |w, h, rgba: &[u8]| match jpeg {
            Some(quality) => px_paint::jpeg::encode(w, h, rgba, quality),
            None => px_paint::png::encode(w, h, rgba).ok(),
        };
        self.page(None, |p| {
            if p.boards.all.get(&node).is_some_and(|d| !d.ours) {
                let shown = p.boards.picture(node)?;
                return file(shown.width, shown.height, &shown.rgba);
            }
            let clear = Board::new(size.0, size.1)?.picture();
            file(size.0, size.1, &clear.rgba)
        })
    }

    fn decode(&mut self, file: &[u8]) -> Option<Bits> {
        Some(bits(crate::images::decode(file)?, false))
    }

    fn bits_with(&mut self, (width, height): (u32, u32), rgba: Vec<u8>) -> Option<Bits> {
        let picture = ImageData {
            width,
            height,
            natural: (width, height),
            rgba,
        };
        picture
            .is_well_formed()
            .then(|| bits(Arc::new(picture), false))
    }

    fn pixels(&mut self, of: &Bits) -> Option<Vec<u8>> {
        let from = of.of.downcast_ref::<Source>().filter(|s| !s.ours)?;
        let p = &from.picture;
        ((p.width, p.height) == of.size).then(|| p.rgba.clone())
    }

    fn drawn(&mut self, size: (u32, u32), drawing: &Drawing) -> Option<Bits> {
        self.boards(None, |b| b.drawn(size, drawing))
    }

    fn bits(&mut self, node: NodeId) -> Option<Bits> {
        self.page(None, |p| {
            if let Some(ours) = p.boards.all.get(&node).map(|d| d.ours) {
                return Some(bits(p.boards.picture(node)?, ours));
            }
            let arena = p.doc.as_ref()?.arena.borrow();
            let mut keys = candidates(&arena, node, p.window())
                .into_iter()
                .filter_map(|raw| p.res.key(&raw));
            keys.find_map(|key| {
                let picture = Arc::clone(p.res.images.get(&key)?);
                Some(Bits {
                    size: picture.natural,
                    clean: p.res.is_own_picture(&key),
                    of: Rc::new(Source {
                        picture,
                        ours: false,
                    }),
                })
            })
        })
    }

    fn holds(&mut self, outline: &Outline, point: (f64, f64)) -> bool {
        outlined(outline).shape().holds(at(point))
    }

    fn measure(&mut self, words: &Words) -> Measured {
        self.boards(Measured::default(), |b| b.written(words).size)
    }

    fn color(&mut self, text: &str) -> Option<[u8; 4]> {
        px_css::script::color(text)
    }

    fn svg_path(&mut self, text: &str) -> Vec<Step> {
        let to = |p: P| (p.x.0 as f64 / 65536., p.y.0 as f64 / 65536.);
        let mut out = Vec::new();
        for seg in parse_path(text) {
            match seg {
                Seg::M(p) => out.push(Step::Move(to(p))),
                Seg::L(p) => out.push(Step::Line(to(p))),
                Seg::C(a, b, p) => out.push(Step::Curve(to(a), to(b), to(p))),
                Seg::Z => out.push(Step::Close),
                Seg::A(a) => arc(&a, &mut out),
            }
        }
        out
    }
}

/// An arc of an SVG path, as curves.
fn arc(a: &px_image::vector::Arc, out: &mut Vec<Step>) {
    let f = |v: Q| v.0 as f64 / 65536.;
    let angle = |v: i64| v as f64 / f64::from(1 << 30);
    let (from, sweep) = (angle(a.t1), angle(a.dt));
    let parts = (sweep.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.);
    let step = sweep / parts;
    let k = 4. / 3. * (step / 4.).tan();
    let (s, c) = (f(a.sin), f(a.cos));
    let put = |x: f64, y: f64| {
        let (x, y) = (x * f(a.rx), y * f(a.ry));
        (f(a.cx) + x * c - y * s, f(a.cy) + x * s + y * c)
    };
    for i in 0..parts as u32 {
        let t = from + step * f64::from(i);
        let ((sa, ca), (sb, cb)) = (t.sin_cos(), (t + step).sin_cos());
        out.push(Step::Curve(
            put(ca - k * sa, sa + k * ca),
            put(cb + k * sb, sb - k * cb),
            put(cb, sb),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that a script can give, out of a row that is the same each time.
    struct Row(u64);

    impl Row {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn number(&mut self) -> f64 {
            const ODD: [f64; 12] = [
                0.,
                -0.,
                1.,
                -1.,
                1e-300,
                1e300,
                -1e300,
                65536.,
                16_777_216.,
                1e-5,
                0.5,
                33.3,
            ];
            let n = self.next();
            if n.is_multiple_of(4) {
                return ODD[(n >> 8) as usize % ODD.len()];
            }
            ((n >> 8) % 4000) as f64 / 20. - 60.
        }

        fn many<const N: usize>(&mut self) -> [f64; N] {
            std::array::from_fn(|_| self.number())
        }

        fn point(&mut self) -> (f64, f64) {
            (self.number(), self.number())
        }

        fn outline(&mut self) -> Outline {
            let n = self.next() % 9;
            let steps = (0..n).map(|_| match self.next() % 5 {
                0 => Step::Move(self.point()),
                1 | 2 => Step::Line(self.point()),
                3 => Step::Curve(self.point(), self.point(), self.point()),
                _ => Step::Close,
            });
            let steps = Rc::new(steps.collect::<Vec<_>>());
            Outline {
                steps,
                matrix: self.many(),
                even_odd: self.next().is_multiple_of(2),
                pen: self.pen(),
            }
        }

        fn pen(&mut self) -> Option<canvas::Pen> {
            let n = self.next();
            n.is_multiple_of(2).then(|| canvas::Pen {
                width: self.number().abs(),
                cap: canvas::Cap::Round,
                join: canvas::Join::Miter,
                miter: self.number().abs(),
                dashes: Rc::new(self.many::<2>().map(f64::abs).to_vec()),
                offset: self.number(),
            })
        }
    }

    #[test]
    fn no_number_stops_it() {
        let mut row = Row(7);
        let mut boards = Boards::default();
        let node = px_dom::parse("<canvas>").arena.document();
        boards.put(node, (40, 30), false);
        let picture = Arc::new(ImageData {
            width: 8,
            height: 8,
            natural: (16, 16),
            rgba: vec![200; 8 * 8 * 4],
        });
        let of = Bits {
            size: (16, 16),
            clean: true,
            of: Rc::new(Source {
                picture,
                ours: false,
            }),
        };
        let words = Words {
            text: "Ag \u{5d0}".into(),
            font: "italic 20px serif".into(),
            spacing: "1px".into(),
            rtl: false,
        };
        let ops = ["source-over", "copy", "xor", "luminosity", "destination-in"];
        let mut clip = None;
        for i in 0..250 {
            let stops = vec![(0., [255, 0, 0, 255]), (1., [0, 0, 255, 0])];
            let what = match i % 5 {
                0 | 1 => What::Shape(row.outline()),
                2 => What::Clear(row.outline()),
                3 => What::Words {
                    words: words.clone(),
                    at: row.point(),
                    narrow: row.number(),
                    matrix: row.many(),
                    pen: row.pen(),
                },
                _ => What::Picture {
                    of: of.clone(),
                    from: row.many(),
                    to: row.many(),
                    matrix: row.many(),
                    smooth: row.next().is_multiple_of(2),
                },
            };
            let ink = match row.next() % 5 {
                0 => canvas::Ink::Color([1, 2, 3, 200]),
                1 => canvas::Ink::Linear(row.many(), stops),
                2 => canvas::Ink::Circles(row.many(), stops),
                3 => canvas::Ink::Around(row.many(), stops),
                _ => canvas::Ink::Tile {
                    of: of.clone(),
                    repeat: (true, i % 2 == 0),
                    matrix: row.many(),
                },
            };
            if i % 50 == 0 {
                clip = Some(Rc::new(canvas::Clip {
                    path: row.outline(),
                    within: clip.take(),
                    made: std::cell::RefCell::new(None),
                }));
            }
            let shadow = (i % 7 == 0).then(|| canvas::Cast {
                color: [0, 0, 0, 90],
                blur: row.number().abs(),
                offset: row.point(),
            });
            let drawing = Drawing {
                what,
                ink,
                matrix: row.many(),
                alpha: 0.7,
                op: ops[i % ops.len()].into(),
                clip: clip.clone().filter(|_| i % 3 == 0),
                shadow,
            };
            boards.draw(node, &drawing);
        }
        assert_eq!(
            boards.picture(node).map(|p| p.rgba.len()),
            Some(40 * 30 * 4)
        );
    }

    #[test]
    fn there_is_only_so_much_room() {
        let mut boards = Boards::default();
        let arena = px_dom::parse("<canvas></canvas><canvas>").arena;
        let all: Vec<NodeId> = arena.descendants(arena.document()).take(6).collect();
        for node in &all {
            boards.put(*node, (4096, 4096), false);
        }
        let there = all.iter().filter(|n| boards.all[n].board.is_some());
        assert_eq!(there.count(), 4);
        boards.put(all[0], (5000, 5000), false);
        assert!(boards.picture(all[0]).is_none());
    }
}
