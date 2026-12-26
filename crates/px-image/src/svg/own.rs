//! What a stylesheet says of an element's own shape and place: its geometry (SVG 2,
//! section 7) and how it is moved (css-transforms-1, for elements without a box). An
//! attribute of the same name counts where no rule says anything.

use std::rc::Rc;

use super::doc::El;
use super::fixed::Q;
use super::geom::{Mat, p};
use super::render::Box4;
use super::values::{Len, parse_length, parse_number, parse_transform};

/// The properties that are a length, by name.
const LENGTHS: [&str; 9] = ["x", "y", "width", "height", "cx", "cy", "r", "rx", "ry"];
/// The most functions in a `transform`.
const MAX_FUNCTIONS: usize = 64;

/// How far something moves: so many pixels, and hundredths of a box's width and height.
type Far = [Q; 3];

/// How an element is moved: around its corner, then by so much.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    /// What it does to a shape. Its last two numbers are none.
    turn: Mat,
    by: [Far; 2],
}

const STILL: Far = [Q::ZERO; 3];

fn plus(a: Far, b: Far) -> Far {
    let ([a, b, c], [x, y, z]) = (a, b);
    [a + x, b + y, c + z]
}

/// `m` of a way across and a way down.
fn along(m: &Mat, [x, y]: [Far; 2]) -> [Far; 2] {
    let ([x, xw, xh], [y, yw, yh]) = (x, y);
    [
        [m.a * x + m.c * y, m.a * xw + m.c * yw, m.a * xh + m.c * yh],
        [m.b * x + m.d * y, m.b * xw + m.d * yw, m.b * xh + m.d * yh],
    ]
}

impl Moved {
    fn turning(m: Mat) -> Moved {
        let Mat { a, b, c, d, e, f } = m;
        let (e, f) = ([e, Q::ZERO, Q::ZERO], [f, Q::ZERO, Q::ZERO]);
        Moved {
            turn: Mat {
                a,
                b,
                c,
                d,
                e: Q::ZERO,
                f: Q::ZERO,
            },
            by: [e, f],
        }
    }

    fn by(x: Far, y: Far) -> Moved {
        Moved {
            turn: Mat::IDENTITY,
            by: [x, y],
        }
    }

    fn then(&self, next: &Moved) -> Moved {
        let [x, y] = along(&self.turn, next.by);
        let [ax, ay] = self.by;
        Moved {
            turn: self.turn.mul(&next.turn),
            by: [plus(ax, x), plus(ay, y)],
        }
    }

    /// The ten numbers of `px-css`: four factors, then how far across and down.
    fn numbers(v: &str) -> Option<Moved> {
        let mut all = v.split_whitespace().map(parse_number);
        let mut next = || all.next().flatten();
        let turn = Mat {
            a: next()?,
            b: next()?,
            c: next()?,
            d: next()?,
            e: Q::ZERO,
            f: Q::ZERO,
        };
        let by = [[next()?, next()?, next()?], [next()?, next()?, next()?]];
        Some(Moved { turn, by })
    }

    /// The list of functions of a stylesheet, which have units.
    fn parse(v: &str) -> Option<Moved> {
        let mut all = Moved::turning(Mat::IDENTITY);
        for one in v.split_inclusive(')').take(MAX_FUNCTIONS) {
            if one.trim().is_empty() {
                break;
            }
            let (name, inner) = one.trim().strip_suffix(')')?.split_once('(')?;
            let args: Vec<&str> = inner.split(',').map(str::trim).collect();
            let far = |n: usize, part: usize| -> Option<Far> {
                let Some(text) = args.get(n) else {
                    return Some(STILL);
                };
                let Len { v, pct } = parse_length(text)?;
                let mut out = STILL;
                *out.get_mut(if pct { part } else { 0 })? = v;
                Some(out)
            };
            let turn = |n: usize| angle(args.get(n)?);
            let times = |n: usize| -> Option<Q> {
                let text = args.get(n)?;
                match text.strip_suffix('%') {
                    Some(t) => Some(parse_number(t)?.scale(1, 100)),
                    None => parse_number(text),
                }
            };
            let (one, none) = (Q::ONE, Q::ZERO);
            let made = match name.trim().to_ascii_lowercase().as_str() {
                "translate" | "translate3d" => Moved::by(far(0, 1)?, far(1, 2)?),
                "translatex" => Moved::by(far(0, 1)?, STILL),
                "translatey" => Moved::by(STILL, far(0, 2)?),
                "rotate" | "rotatez" => Moved::turning(Mat::rotate(turn(0)?)),
                "scale" | "scale3d" => {
                    let x = times(0)?;
                    let y = if args.len() > 1 { times(1)? } else { x };
                    Moved::turning(Mat::scaling(x, y))
                }
                "scalex" => Moved::turning(Mat::scaling(times(0)?, one)),
                "scaley" => Moved::turning(Mat::scaling(one, times(0)?)),
                "skewx" => Moved::turning(Mat::skew_x(turn(0)?)),
                "skewy" => Moved::turning(Mat::skew_y(turn(0)?)),
                "skew" => {
                    let y = if args.len() > 1 { turn(1)? } else { none };
                    let (x, y) = (Mat::skew_x(turn(0)?), Mat::skew_y(y));
                    Moved::turning(Mat {
                        b: y.b,
                        c: x.c,
                        ..Mat::IDENTITY
                    })
                }
                "matrix" => Moved::turning(Mat {
                    a: times(0)?,
                    b: times(1)?,
                    c: times(2)?,
                    d: times(3)?,
                    e: times(4)?,
                    f: times(5)?,
                }),
                _ => return None,
            };
            all = all.then(&made);
        }
        Some(all)
    }
}

/// An angle, in degrees.
fn angle(v: &str) -> Option<Q> {
    let of = |unit: &str| v.strip_suffix(unit).and_then(parse_number);
    of("deg")
        .or_else(|| of("grad").map(|n| n.scale(9, 10)))
        .or_else(|| of("rad").map(|n| n.scale(180_000_000, 3_141_593)))
        .or_else(|| of("turn").map(|n| n.scale(360, 1)))
        .or_else(|| parse_number(v).filter(|n| *n == Q::ZERO))
}

/// `transform-origin`: across and down.
fn origin(v: &str) -> Option<[Far; 2]> {
    let side = |t: &str, part: usize| -> Option<Far> {
        let share = |n: i64| {
            let mut out = STILL;
            *out.get_mut(part)? = Q::int(50 * n);
            Some(out)
        };
        match t {
            "left" | "top" => Some(STILL),
            "center" => share(1),
            "right" | "bottom" => share(2),
            t => {
                let Len { v, pct } = parse_length(t)?;
                let mut out = STILL;
                *out.get_mut(if pct { part } else { 0 })? = v;
                Some(out)
            }
        }
    };
    let mut words = v.split_whitespace();
    let (mut a, mut b) = (words.next()?, words.next().unwrap_or("center"));
    if matches!(a, "top" | "bottom") || matches!(b, "left" | "right") {
        (a, b) = (b, a);
    }
    Some([side(a, 1)?, side(b, 2)?])
}

/// What the rules say of one element. Nothing in it inherits it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
    lengths: [Option<Len>; 9],
    /// `d`: the path.
    pub path: Option<Rc<str>>,
    moved: Option<Moved>,
    /// Whether the `transform` attribute counts as well, after that.
    with_attribute: bool,
    around: Option<[Far; 2]>,
    /// `transform-box`: parts are of the shape itself, and not of the picture.
    of_shape: bool,
    /// And of the line around that as well.
    with_line: bool,
}

impl Own {
    /// One declaration. What is none of these changes nothing.
    pub fn say(&mut self, name: &str, v: &str) {
        if let Some(at) = LENGTHS.iter().position(|n| *n == name) {
            if let (Some(slot), Some(len)) = (self.lengths.get_mut(at), parse_length(v)) {
                *slot = Some(len);
            }
            return;
        }
        match name {
            "d" => {
                let text = v.strip_prefix("path(").and_then(|v| v.strip_suffix(')'));
                let text = text.map(|t| t.trim().trim_matches(['"', '\'']));
                if let Some(text) = text {
                    self.path = Some(Rc::from(text));
                }
            }
            "transform" => {
                (self.moved, self.with_attribute) = (Moved::parse(v), false);
            }
            // Made by the page's cascade (`px-css`).
            "moved" => (self.moved, self.with_attribute) = (Moved::numbers(v), false),
            "moved-with" => (self.moved, self.with_attribute) = (Moved::numbers(v), true),
            "transform-origin" => self.around = origin(v),
            "transform-box" => {
                self.with_line = matches!(v, "stroke-box" | "border-box");
                self.of_shape = self.with_line || matches!(v, "fill-box" | "content-box");
            }
            _ => {}
        }
    }

    /// A length of the element: what the rules say, or its attribute.
    pub fn length(&self, el: &El, name: &str, basis: Q) -> Option<Q> {
        let at = LENGTHS.iter().position(|n| *n == name);
        at.and_then(|at| self.lengths.get(at).copied().flatten())
            .or_else(|| parse_length(el.attr(name)?))
            .map(|l| l.resolve(basis))
    }

    /// Whether how it is moved goes by where its shape is.
    pub fn needs_shape(&self) -> bool {
        self.of_shape && (self.moved.is_some() || self.around.is_some())
    }

    /// The box that parts are of, of the box of the shape, when its line is this wide.
    pub fn reaches(&self, (x, y, w, h): Box4, line: Q) -> Box4 {
        if !self.with_line {
            return (x, y, w, h);
        }
        let half = line.scale(1, 2);
        (x - half, y - half, w + line, h + line)
    }

    /// How it is moved. `of` is the box that parts are of.
    pub fn place(&self, el: &El, (x, y, w, h): Box4) -> Option<Mat> {
        let said = el.attr("transform").and_then(parse_transform);
        let m = match &self.moved {
            None if self.around.is_none() => return said,
            None => Moved::turning(said?),
            Some(m) => match said.filter(|_| self.with_attribute) {
                Some(then) => m.then(&Moved::turning(then)),
                None => m.clone(),
            },
        };
        let far = |[n, wide, high]: Far| n + (wide * w + high * h).scale(1, 100);
        let [ox, oy] = self.around.unwrap_or([STILL, STILL]).map(far);
        let (ox, oy) = (x + ox, y + oy);
        let [e, f] = m.by.map(far);
        let to = p(ox, oy);
        let turned = m.turn.apply(to);
        Some(Mat {
            e: e + to.x - turned.x,
            f: f + to.y - turned.y,
            ..m.turn
        })
    }
}
