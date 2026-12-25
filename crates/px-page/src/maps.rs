//! Pictures with links in them (HTML, "image maps"): an `<img usemap>` shows the shapes that
//! the `<area>` elements of a `<map>` say, which are seen nowhere else.

use px_dom::{Arena, NodeId};

use crate::page::attr;

/// The most numbers of one shape that are looked at.
const MOST: usize = 2000;

/// The area of the picture `img` at a point of it, in the page's own pixels from the corner
/// of what is in its box. `size` is how large that is.
pub(crate) fn area_at(
    arena: &Arena,
    img: NodeId,
    point: (f64, f64),
    size: (f64, f64),
) -> Option<NodeId> {
    areas(arena, img).into_iter().find(|a| {
        let node = arena.get(*a);
        node.is_some_and(|n| Shape::of(n, size).covers(point))
    })
}

/// The areas of a picture, in order, with the rectangle around each: left, top, right and
/// bottom, inside the picture.
pub(crate) fn boxes(arena: &Arena, img: NodeId, size: (f64, f64)) -> Vec<(NodeId, [f64; 4])> {
    let one = |id: NodeId| Some((id, Shape::of(arena.get(id)?, size).around(size)?));
    areas(arena, img).into_iter().filter_map(one).collect()
}

fn areas(arena: &Arena, img: NodeId) -> Vec<NodeId> {
    let named = arena.get(img).filter(|n| n.is_html("img"));
    let named = named.and_then(|n| attr(n, "usemap"));
    let Some(name) = named.and_then(|u| Some(u.split_once('#')?.1)) else {
        return Vec::new();
    };
    if name.is_empty() {
        return Vec::new();
    }
    let called = |n: &NodeId| {
        arena.get(*n).is_some_and(|n| {
            n.is_html("map") && (attr(n, "name") == Some(name) || attr(n, "id") == Some(name))
        })
    };
    let Some(map) = arena.descendants(arena.document()).find(called) else {
        return Vec::new();
    };
    let is_area = |n: &NodeId| arena.get(*n).is_some_and(|n| n.is_html("area"));
    arena.descendants(map).filter(is_area).collect()
}

enum Shape {
    Nothing,
    Rect([f64; 4]),
    Circle([f64; 3]),
    Poly(Vec<(f64, f64)>),
}

impl Shape {
    fn of(area: &px_dom::Node, (width, height): (f64, f64)) -> Shape {
        let is = attr(area, "shape").unwrap_or_default().trim();
        let is = is.to_ascii_lowercase();
        let n = numbers(attr(area, "coords").unwrap_or_default());
        match is.as_str() {
            "default" => Shape::Rect([0., 0., width, height]),
            "circle" | "circ" => match *n {
                [x, y, r, ..] if r > 0. => Shape::Circle([x, y, r]),
                _ => Shape::Nothing,
            },
            "poly" | "polygon" if n.len() >= 6 => {
                let (points, _) = n.as_chunks::<2>();
                Shape::Poly(points.iter().map(|[x, y]| (*x, *y)).collect())
            }
            "poly" | "polygon" => Shape::Nothing,
            _ => match *n {
                [a, b, c, d, ..] => Shape::Rect([a.min(c), b.min(d), a.max(c), b.max(d)]),
                _ => Shape::Nothing,
            },
        }
    }

    fn covers(&self, (x, y): (f64, f64)) -> bool {
        match self {
            Shape::Nothing => false,
            Shape::Rect([l, t, r, b]) => x >= *l && x < *r && y >= *t && y < *b,
            Shape::Circle([cx, cy, r]) => (x - cx).hypot(y - cy) <= *r,
            Shape::Poly(points) => {
                // Even and odd, as the standard has it.
                let next = points.iter().cycle().skip(1);
                let mut inside = false;
                for ((ax, ay), (bx, by)) in points.iter().zip(next) {
                    if (*ay > y) != (*by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
                        inside = !inside;
                    }
                }
                inside
            }
        }
    }

    fn around(&self, (width, height): (f64, f64)) -> Option<[f64; 4]> {
        let [l, t, r, b] = match self {
            Shape::Nothing => return None,
            Shape::Rect(r) => *r,
            Shape::Circle([x, y, r]) => [x - r, y - r, x + r, y + r],
            Shape::Poly(points) => {
                let from = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                points.iter().fold(from, |[l, t, r, b], (x, y)| {
                    [l.min(*x), t.min(*y), r.max(*x), b.max(*y)]
                })
            }
        };
        let inside = [l.max(0.), t.max(0.), r.min(width), b.min(height)];
        (inside[0] < inside[2] && inside[1] < inside[3]).then_some(inside)
    }
}

/// HTML, "parse a list of floating-point numbers": what stands between them hardly matters.
fn numbers(text: &str) -> Vec<f64> {
    let between = |c: char| c.is_ascii_whitespace() || matches!(c, ',' | ';');
    let of = |w: &str| {
        let w = w.trim_start_matches(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | '.'));
        let end = w
            .char_indices()
            .find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || *c == '-' && *i == 0));
        let number = w.get(..end.map_or(w.len(), |(i, _)| i))?;
        Some(number.parse().unwrap_or(0.))
    };
    let words = text.split(between).filter(|w| !w.is_empty());
    words.take(MOST).filter_map(of).collect()
}

#[cfg(test)]
mod tests {
    use super::{area_at, boxes, numbers};
    use crate::page::Document;

    #[test]
    fn numbers_are_read_as_they_are_written() {
        assert_eq!(numbers("1, 2;3 4.5,-6"), [1., 2., 3., 4.5, -6.]);
        assert_eq!(numbers("10px,x20,,?"), [10., 20., 0.]);
        assert_eq!(numbers(""), [0.; 0]);
    }

    #[test]
    fn the_first_shape_at_a_point_counts() {
        let doc = Document::read(
            "<img usemap='#m'><map name=m><area coords='30,30,10,10'>\
             <p><area shape=circle coords='50,50,10'></p>\
             <area shape=poly coords='60,0,100,0,100,40'><area shape=rect coords='1,2'>\
             <area shape=default></map><img usemap='#none'><img usemap=m>",
            true,
        )
        .unwrap();
        let arena = doc.arena.borrow();
        let all: Vec<_> = arena.descendants(arena.document()).collect();
        let of = |name: &str| {
            let is = |n: &&px_dom::NodeId| arena.get(**n).unwrap().is_html(name);
            all.iter().filter(is).copied().collect::<Vec<_>>()
        };
        let (imgs, areas) = (of("img"), of("area"));
        let size = (100., 80.);
        for (point, area) in [
            ((10., 10.), 0),
            ((30., 10.), 4),
            ((50., 60.), 1),
            ((58., 58.), 4),
            ((99., 30.), 2),
            ((61., 30.), 4),
        ] {
            let at = area_at(&arena, imgs[0], point, size);
            assert_eq!(at, Some(areas[area]), "{point:?}");
            assert_eq!(area_at(&arena, imgs[1], point, size), None);
            assert_eq!(area_at(&arena, imgs[2], point, size), None);
        }
        let around: Vec<_> = boxes(&arena, imgs[0], size);
        assert_eq!(around.len(), 4);
        assert_eq!(around[2], (areas[2], [60., 0., 100., 40.]));
    }
}
