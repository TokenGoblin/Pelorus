//! `<marker>`: the arrow at the end of a line, and the dots along it (SVG 2 section 13.7).
//!
//! One is drawn at each corner of a path, a line, a polyline or a polygon that names it,
//! turned the way the line goes there. What goes over its edge is not cut off.

use std::rc::Rc;

use super::fixed::{Q, sincos};
use super::geom::{Mat, P, p};
use super::paint::Layer;
use super::path::{Arc, Seg};
use super::render::{Env, MAX_USE_DEPTH, Renderer, diag, view_box, viewport_transform};
use super::style::{self, Style};
use super::values::{parse_length, parse_number};
use crate::DecodeError;

/// At the first corner, at those between, and at the last.
pub type Markers = [Option<Rc<str>>; 3];

/// The elements whose lines have corners.
pub fn has_corners(kind: &str) -> bool {
    matches!(kind, "path" | "line" | "polyline" | "polygon")
}

/// A corner: where it is, how the line comes to it and how it goes on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Corner {
    at: P,
    comes: P,
    goes: P,
}

impl Corner {
    /// The way it is turned: between the two.
    fn way(&self) -> P {
        let (a, b) = (self.comes.unit(), self.goes.unit());
        let both = a.add(b).unit();
        if both == P::default() { b } else { both }
    }
}

/// The first of these that is any way at all.
fn first_way(all: [P; 3]) -> P {
    let any = |v: &P| *v != P::default();
    all.into_iter().find(any).unwrap_or_default()
}

/// The way an arc goes at its angle `t`.
fn along(arc: &Arc, t: i64) -> P {
    let (s, c) = sincos(t);
    let (x, y) = (-(arc.rx * s), arc.ry * c);
    let way = p((arc.cos * x) - (arc.sin * y), (arc.sin * x) + (arc.cos * y));
    if arc.dt < 0 { p(-way.x, -way.y) } else { way }
}

fn corners(segs: &[Seg]) -> Vec<Corner> {
    let mut out: Vec<Corner> = Vec::new();
    let mut began = 0;
    for seg in segs {
        let here = out.last().map_or(P::default(), |c| c.at);
        let (at, goes, comes) = match seg {
            Seg::M(to) => {
                began = out.len();
                out.push(Corner {
                    at: *to,
                    ..Corner::default()
                });
                continue;
            }
            Seg::L(to) => (*to, to.sub(here), to.sub(here)),
            Seg::C(a, b, to) => (
                *to,
                first_way([a.sub(here), b.sub(here), to.sub(here)]),
                first_way([to.sub(*b), to.sub(*a), to.sub(here)]),
            ),
            Seg::A(arc) => (
                arc.end,
                along(arc, arc.t1),
                along(arc, arc.t1.saturating_add(arc.dt)),
            ),
            Seg::Z => {
                let first = out.get(began).copied().unwrap_or_default();
                (first.at, first.at.sub(here), first.at.sub(here))
            }
        };
        if let Some(last) = out.last_mut() {
            last.goes = goes;
        }
        let mut corner = Corner {
            at,
            comes,
            goes: P::default(),
        };
        if matches!(seg, Seg::Z)
            && let Some(first) = out.get_mut(began)
        {
            first.comes = comes;
            corner.goes = first.goes;
        }
        out.push(corner);
    }
    out
}

/// Which way `orient` has it turned.
#[derive(Clone, Copy)]
enum Orient {
    /// As the line goes; the first one the other way round, if so.
    Auto {
        back: bool,
    },
    Angle(Q),
}

fn orient(said: Option<&str>) -> Orient {
    let said = said.unwrap_or("0").trim();
    match said {
        "auto" => Orient::Auto { back: false },
        "auto-start-reverse" => Orient::Auto { back: true },
        n => Orient::Angle(parse_number(n.trim_end_matches("deg")).unwrap_or(Q::ZERO)),
    }
}

impl Renderer<'_> {
    /// The style of an element where it is written, whoever shows it.
    pub fn style_there(&self, id: u32, color: [u8; 4]) -> Style {
        let mut way = vec![id];
        while let Some(up) = way.last().and_then(|at| self.doc.parent_of(*at)) {
            way.push(up);
        }
        let first = Style::initial(color);
        let one = |s, at| style::compute(self.doc, self.rules, at, &s);
        way.into_iter().rev().fold(first, one)
    }

    /// Draw what a line has at its corners.
    pub fn markers(
        &mut self,
        segs: &[Seg],
        env: &Env,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        let all = env.style.markers.clone();
        if !env.style.visible || all.iter().all(Option::is_none) || env.use_depth >= MAX_USE_DEPTH {
            return Ok(());
        }
        let corners = corners(segs);
        let last = corners.len().saturating_sub(1);
        for (which, name) in all.iter().enumerate() {
            let Some(name) = name else { continue };
            for (n, corner) in corners.iter().enumerate() {
                let here = match which {
                    0 => n == 0,
                    1 => n > 0 && n < last,
                    _ => n == last,
                };
                if here {
                    self.marker(name, corner, which == 0, env, layer)?;
                }
            }
        }
        Ok(())
    }

    fn marker(
        &mut self,
        name: &str,
        corner: &Corner,
        first: bool,
        env: &Env,
        layer: &mut Layer,
    ) -> Result<(), DecodeError> {
        let doc = self.doc;
        let found = doc.by_id(name).and_then(|i| Some((i, doc.get(i)?)));
        let Some((id, el)) = found.filter(|(_, e)| e.name == "marker") else {
            return Ok(());
        };
        // One that is at a line of its own would never end.
        if self.drawn_in.contains(&id) {
            return Ok(());
        }
        let len = |name: &str, basis: Q, or: i64| {
            let said = el.attr(name).and_then(parse_length);
            said.map_or(Q::int(or), |l| l.resolve(basis))
        };
        let (w, h) = (
            len("markerWidth", env.vp.0, 3),
            len("markerHeight", env.vp.1, 3),
        );
        if w.0 <= 0 || h.0 <= 0 {
            return Ok(());
        }
        let turned = match orient(el.attr("orient")) {
            Orient::Angle(a) => Mat::rotate(a),
            Orient::Auto { back } => {
                let mut way = corner.way();
                if back && first {
                    way = p(-way.x, -way.y);
                }
                if way == P::default() {
                    way = p(Q::ONE, Q::ZERO);
                }
                Mat {
                    a: way.x,
                    b: way.y,
                    c: -way.y,
                    d: way.x,
                    ..Mat::IDENTITY
                }
            }
        };
        let mut to = env.ctm;
        to = to
            .mul(&Mat::translate(corner.at.x, corner.at.y))
            .mul(&turned);
        if el.attr("markerUnits") != Some("userSpaceOnUse") {
            let k = env.style.stroke_width.resolve(diag(env.vp));
            to = to.mul(&Mat::scaling(k, k));
        }
        let (inside, vp) = match view_box(el) {
            Some(vb) => {
                let fit = viewport_transform(vb, el.attr("preserveAspectRatio"), w, h);
                (fit, (vb.2, vb.3))
            }
            None => (Mat::IDENTITY, (w, h)),
        };
        // The point of it that comes to the corner.
        let at = inside.apply(p(len("refX", vp.0, 0), len("refY", vp.1, 0)));
        let inner = Env {
            ctm: to.mul(&Mat::translate(-at.x, -at.y)).mul(&inside),
            vp,
            style: self.style_there(id, env.style.color),
            use_depth: env.use_depth + 1,
        };
        // Its box is where its `viewBox` comes to, or begins where what is in it does.
        let room = Env {
            ctm: to.mul(&Mat::translate(-at.x, -at.y)),
            ..inner.clone()
        };
        self.drawn_in.push(id);
        let drawn = self.inside((Q::ZERO, Q::ZERO, w, h), &room, |r| {
            r.children(id, &inner, layer)
        });
        self.drawn_in.pop();
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::super::path::parse_path;
    use super::*;

    /// The ways at the corners of a path, in eighths of a turn.
    fn ways(d: &str) -> Vec<Option<i64>> {
        let eighth = |c: &Corner| {
            let w = c.way();
            (w != P::default()).then(|| {
                let turn = super::super::fixed::atan2(w.y, w.x);
                let part = super::super::fixed::TWO_PI / 8;
                (turn + part / 2).div_euclid(part).rem_euclid(8)
            })
        };
        corners(&parse_path(d)).iter().map(eighth).collect()
    }

    #[test]
    fn it_is_turned_the_way_the_line_goes() {
        assert_eq!(ways("M0 0H10"), [Some(0), Some(0)]);
        assert_eq!(ways("M0 0H10V10"), [Some(0), Some(1), Some(2)]);
        assert_eq!(ways("M0 0V-5"), [Some(6), Some(6)]);
        assert_eq!(
            ways("M0 0H10V10H0Z"),
            [Some(7), Some(1), Some(3), Some(5), Some(7)]
        );
        assert_eq!(ways("M0 0C0 0 0 5 5 5"), [Some(2), Some(0)]);
        assert_eq!(ways("M0 0A5 5 0 0 1 5 5"), [Some(0), Some(2)]);
        assert_eq!(ways("M5 5A5 5 0 0 0 0 0"), [Some(6), Some(4)]);
        assert_eq!(ways("M3 3"), [None]);
        assert_eq!(ways("M0 0H5M0 9V20"), [Some(0), Some(0), Some(2), Some(2)]);
        // There and back.
        assert_eq!(ways("M0 0H5H0"), [Some(0), Some(4), Some(4)]);
    }
}
