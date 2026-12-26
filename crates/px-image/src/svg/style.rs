//! Computed style: the presentation properties the renderer understands.

use std::rc::Rc;

use super::css::{Rule, parse_decls};
use super::doc::{Doc, El};
use super::fixed::Q;
use super::marker::Markers;
use super::own::Own;
use super::stroke::{Cap, Join};
use super::text::{Anchor, Baseline};
use super::values::{Color, Len, number_list, parse_color, parse_fraction, parse_length};

/// A `fill` or `stroke` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paint {
    None,
    Color(Color),
    /// `url(#id)` with an optional fallback colour (`None` inside means the
    /// fallback is `none`).
    Url(String, Option<Option<Color>>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    // Inherited.
    pub fill: Paint,
    pub fill_opacity: Q,
    pub fill_even_odd: bool,
    pub clip_even_odd: bool,
    pub stroke: Paint,
    pub stroke_opacity: Q,
    pub stroke_width: Len,
    pub cap: Cap,
    pub join: Join,
    pub miter_limit: Q,
    pub dash: Vec<Len>,
    pub dash_offset: Len,
    pub color: [u8; 4],
    pub visible: bool,
    pub font_family: Rc<str>,
    pub font_size: Q,
    pub font_weight: u16,
    pub italic: bool,
    pub letter_spacing: Q,
    pub anchor: Anchor,
    pub baseline: Baseline,
    pub keeps_spaces: bool,
    /// `paint-order`: the line around a shape is under what is in it.
    pub stroke_first: bool,
    /// `color-interpolation-filters`: colours are counted by their light.
    pub linear_filters: bool,
    /// What is at the corners of a line.
    pub markers: Markers,
    // Not inherited.
    /// The size of the letters around it, for one that is said in parts of that.
    around: Q,
    /// `vector-effect`: its line is as wide as it says at every size.
    pub same_width: bool,
    pub opacity: Q,
    pub display: bool,
    /// `overflow`: what is in it and reaches out of its box is cut off. Only for what has one.
    pub cuts: bool,
    pub clip_path: Option<Clip>,
    /// The `<mask>` with this id.
    pub mask: Option<String>,
    /// `filter`, as it is written.
    pub filter: Option<Rc<str>>,
    pub flood_color: Color,
    /// `background-color`, which counts for the root of a picture.
    pub ground: Option<Color>,
    pub flood_opacity: Q,
    pub stop_color: Color,
    pub stop_opacity: Q,
    /// Its shape and place, as far as a rule says.
    pub own: Own,
}

impl Style {
    pub fn initial(color: [u8; 4]) -> Style {
        Style {
            fill: Paint::Color(Color::Rgba([0, 0, 0, 255])),
            fill_opacity: Q::ONE,
            fill_even_odd: false,
            clip_even_odd: false,
            stroke: Paint::None,
            stroke_opacity: Q::ONE,
            stroke_width: Len {
                v: Q::ONE,
                pct: false,
            },
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: Q::int(4),
            dash: Vec::new(),
            dash_offset: Len {
                v: Q::ZERO,
                pct: false,
            },
            color,
            visible: true,
            font_family: Rc::from("serif"),
            font_size: MEDIUM,
            font_weight: 400,
            italic: false,
            letter_spacing: Q::ZERO,
            anchor: Anchor::Start,
            baseline: Baseline::Alphabetic,
            keeps_spaces: false,
            stroke_first: false,
            linear_filters: true,
            markers: [None, None, None],
            same_width: false,
            around: MEDIUM,
            opacity: Q::ONE,
            display: true,
            cuts: true,
            clip_path: None,
            mask: None,
            filter: None,
            flood_color: Color::Rgba([0, 0, 0, 255]),
            ground: None,
            flood_opacity: Q::ONE,
            stop_color: Color::Rgba([0, 0, 0, 255]),
            stop_opacity: Q::ONE,
            own: Own::default(),
        }
    }

    /// The style a child starts from: inherited properties kept, the rest reset.
    pub fn child_of(&self) -> Style {
        Style {
            opacity: Q::ONE,
            display: true,
            cuts: true,
            clip_path: None,
            mask: None,
            filter: None,
            flood_color: Color::Rgba([0, 0, 0, 255]),
            ground: None,
            flood_opacity: Q::ONE,
            stop_color: Color::Rgba([0, 0, 0, 255]),
            stop_opacity: Q::ONE,
            own: Own::default(),
            around: self.font_size,
            same_width: false,
            ..self.clone()
        }
    }
}

/// How large letters are when nobody says.
const MEDIUM: Q = Q(16 << 16);

/// Properties that may be given as presentation attributes.
const PRESENTATION: &[&str] = &[
    "transform-origin",
    "transform-box",
    "fill",
    "fill-opacity",
    "fill-rule",
    "clip-rule",
    "stroke",
    "stroke-opacity",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "color",
    "visibility",
    "opacity",
    "display",
    "overflow",
    "clip-path",
    "mask",
    "stop-color",
    "stop-opacity",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "letter-spacing",
    "text-anchor",
    "dominant-baseline",
    "alignment-baseline",
    "paint-order",
    "vector-effect",
    "filter",
    "flood-color",
    "flood-opacity",
    "color-interpolation-filters",
    "marker-start",
    "marker-mid",
    "marker-end",
];

fn parse_paint(v: &str) -> Option<Paint> {
    let t = v.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some(Paint::None);
    }
    if let Some(rest) = t.strip_prefix("url(") {
        let close = rest.find(')')?;
        let target = rest.get(..close)?.trim().trim_matches(['"', '\'']);
        let tail = rest.get(close + 1..).unwrap_or("").trim();
        let fallback = if tail.is_empty() {
            None
        } else if tail.eq_ignore_ascii_case("none") {
            Some(None)
        } else {
            Some(parse_color(tail))
        };
        // Only same-document references are ever followed.
        return match target.strip_prefix('#') {
            Some(id) if !id.is_empty() => Some(Paint::Url(id.to_string(), fallback)),
            _ => Some(match fallback {
                Some(Some(c)) => Paint::Color(c),
                _ => Paint::None,
            }),
        };
    }
    parse_color(t).map(Paint::Color)
}

/// What a `clip-path` says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
    /// The `<clipPath>` with this id.
    Named(String),
    /// `polygon()`, in the box around the shape and its stroke.
    Polygon {
        even_odd: bool,
        points: Vec<[Len; 2]>,
    },
}

/// The most corners of a `polygon()`.
const MAX_CORNERS: usize = 1024;

/// `polygon([evenodd | nonzero,]? <x> <y>, ...)`.
fn polygon(v: &str) -> Option<Clip> {
    let inner = v.trim().strip_prefix("polygon(")?;
    let mut all = inner.get(..inner.find(')')?)?.split(',').peekable();
    let rule = all.next_if(|t| matches!(t.trim(), "evenodd" | "nonzero"));
    let point = |t: &str| {
        let mut parts = t.split_whitespace().map(parse_length);
        let point = [parts.next()??, parts.next()??];
        parts.next().is_none().then_some(point)
    };
    let points = all
        .map(point)
        .take(MAX_CORNERS)
        .collect::<Option<Vec<_>>>()?;
    Some(Clip::Polygon {
        even_odd: rule.is_some_and(|r| r.trim() == "evenodd"),
        points,
    })
}

fn clip_ref(v: &str) -> Option<String> {
    let t = v.trim();
    let inner = t.strip_prefix("url(")?;
    let close = inner.find(')')?;
    let id = inner
        .get(..close)?
        .trim()
        .trim_matches(['"', '\''])
        .strip_prefix('#')?;
    (!id.is_empty()).then(|| id.to_string())
}

/// `font-size`, with letters of this size around.
fn size_of(v: &str, around: Q) -> Option<Q> {
    let part = |n: i64| Some(MEDIUM.scale(n, 1000));
    match v {
        "xx-small" => return part(563),
        "x-small" => return part(625),
        "small" => return part(813),
        "medium" => return Some(MEDIUM),
        "large" => return part(1125),
        "x-large" => return part(1500),
        "xx-large" => return part(2000),
        "smaller" => return Some(around.scale(5, 6)),
        "larger" => return Some(around.scale(6, 5)),
        _ => {}
    }
    let size = if let Some(n) = v.strip_suffix("em").filter(|n| !n.ends_with('r')) {
        super::values::parse_number(n)? * around
    } else {
        parse_length(v)?.resolve(around)
    };
    (size >= Q::ZERO).then_some(size)
}

/// `font-weight`, with this one around.
fn weight_of(v: &str, around: u16) -> Option<u16> {
    match v {
        "normal" => Some(400),
        "bold" => Some(700),
        "bolder" => Some(match around {
            0..350 => 400,
            350..550 => 700,
            _ => 900,
        }),
        "lighter" => Some(match around {
            0..550 => 100,
            550..750 => 400,
            _ => 700,
        }),
        v => v.parse().ok().filter(|n| (1..=1000).contains(n)),
    }
}

/// `font: [<style> || <weight>]? <size>[/<height>]? <families>`.
fn font(s: &mut Style, v: &str) -> Option<()> {
    let (mut italic, mut weight) = (false, 400);
    let mut rest = v;
    loop {
        let (word, after) = rest.split_once(char::is_whitespace)?;
        let after = after.trim_start();
        if let Some(size) = size_of(word.split('/').next()?, s.around) {
            if after.is_empty() {
                return None;
            }
            s.font_size = size;
            s.font_family = Rc::from(after);
            (s.italic, s.font_weight) = (italic, weight);
            return Some(());
        }
        match word {
            "italic" | "oblique" => italic = true,
            "normal" | "small-caps" => {}
            _ => weight = weight_of(word, s.font_weight)?,
        }
        rest = after;
    }
}

/// Apply one declaration. Unknown names and bad values change nothing.
pub fn apply(s: &mut Style, name: &str, value: &str) {
    let v = value.trim();
    if v.eq_ignore_ascii_case("inherit") || v.eq_ignore_ascii_case("initial") {
        return;
    }
    match name {
        "fill" => {
            if let Some(p) = parse_paint(v) {
                s.fill = p;
            }
        }
        "stroke" => {
            if let Some(p) = parse_paint(v) {
                s.stroke = p;
            }
        }
        "fill-opacity" => {
            if let Some(f) = parse_fraction(v) {
                s.fill_opacity = unit(f);
            }
        }
        "stroke-opacity" => {
            if let Some(f) = parse_fraction(v) {
                s.stroke_opacity = unit(f);
            }
        }
        "opacity" => {
            if let Some(f) = parse_fraction(v) {
                s.opacity = unit(f);
            }
        }
        "stop-opacity" => {
            if let Some(f) = parse_fraction(v) {
                s.stop_opacity = unit(f);
            }
        }
        "fill-rule" => s.fill_even_odd = v == "evenodd",
        "clip-rule" => s.clip_even_odd = v == "evenodd",
        "stroke-width" => {
            if let Some(l) = parse_length(v) {
                s.stroke_width = l;
            }
        }
        "stroke-linecap" => {
            s.cap = match v {
                "round" => Cap::Round,
                "square" => Cap::Square,
                _ => Cap::Butt,
            }
        }
        "stroke-linejoin" => {
            s.join = match v {
                "round" => Join::Round,
                "bevel" => Join::Bevel,
                _ => Join::Miter,
            }
        }
        "stroke-miterlimit" => {
            if let Some(f) = super::values::parse_number(v)
                && f >= Q::ONE
            {
                s.miter_limit = f;
            }
        }
        "stroke-dasharray" => {
            s.dash = if v == "none" {
                Vec::new()
            } else {
                // Lengths separated by commas or spaces.
                v.split([',', ' '])
                    .filter(|t| !t.is_empty())
                    .map_while(parse_length)
                    .take(64)
                    .collect()
            };
        }
        "stroke-dashoffset" => {
            if let Some(l) = parse_length(v) {
                s.dash_offset = l;
            }
        }
        "color" => {
            if let Some(Color::Rgba(c)) = parse_color(v) {
                s.color = c;
            }
        }
        "visibility" => s.visible = v == "visible" || v == "inherit",
        "display" => s.display = v != "none",
        "overflow" => s.cuts = !matches!(v, "visible" | "auto"),
        "clip-path" => s.clip_path = clip_ref(v).map(Clip::Named).or_else(|| polygon(v)),
        "mask" => s.mask = clip_ref(v),
        "filter" => s.filter = (v != "none").then(|| Rc::from(v)),
        "color-interpolation-filters" => s.linear_filters = v != "sRGB" && v != "srgb",
        "flood-color" => s.flood_color = parse_color(v).unwrap_or(s.flood_color),
        "flood-opacity" => s.flood_opacity = parse_fraction(v).map_or(s.flood_opacity, unit),
        // A picture behind it is not drawn.
        "background" | "background-color" => {
            let word = |v: &str| parse_color(v);
            s.ground = word(v).or_else(|| v.split_whitespace().find_map(word));
        }
        "font" => {
            let _ = font(s, v);
        }
        "font-family" if !v.is_empty() => s.font_family = Rc::from(v),
        "font-size" => s.font_size = size_of(v, s.around).unwrap_or(s.font_size),
        "font-weight" => s.font_weight = weight_of(v, s.font_weight).unwrap_or(s.font_weight),
        "font-style" => s.italic = v.starts_with("italic") || v.starts_with("oblique"),
        "letter-spacing" => {
            s.letter_spacing = match v.strip_suffix("em").and_then(super::values::parse_number) {
                Some(n) => n * s.font_size,
                None => parse_length(v).map_or(Q::ZERO, |l| l.resolve(s.font_size)),
            };
        }
        "text-anchor" => {
            s.anchor = match v {
                "middle" => Anchor::Middle,
                "end" => Anchor::End,
                _ => Anchor::Start,
            }
        }
        "alignment-baseline" if matches!(v, "auto" | "baseline") => {}
        "dominant-baseline" | "alignment-baseline" => {
            s.baseline = match v {
                "middle" => Baseline::Middle,
                "central" => Baseline::Central,
                "hanging" => Baseline::Hanging,
                "text-before-edge" | "text-top" | "before-edge" | "top" => Baseline::Top,
                "text-after-edge" | "text-bottom" | "after-edge" | "bottom" | "ideographic" => {
                    Baseline::Bottom
                }
                _ => Baseline::Alphabetic,
            }
        }
        "white-space" => s.keeps_spaces = v.starts_with("pre") || v == "break-spaces",
        "paint-order" => s.stroke_first = v.starts_with("stroke"),
        "marker" => {
            let named: Option<Rc<str>> = clip_ref(v).map(Rc::from);
            s.markers = [named.clone(), named.clone(), named];
        }
        "marker-start" | "marker-mid" | "marker-end" => {
            let [start, mid, end] = &mut s.markers;
            let which = match name {
                "marker-start" => start,
                "marker-mid" => mid,
                _ => end,
            };
            *which = clip_ref(v).map(Rc::from);
        }
        "vector-effect" => s.same_width = v == "non-scaling-stroke",
        "stop-color" => {
            if let Some(c) = parse_color(v) {
                s.stop_color = c;
            }
        }
        _ => s.own.say(name, v),
    }
}

fn unit(q: Q) -> Q {
    if q < Q::ZERO {
        Q::ZERO
    } else if q > Q::ONE {
        Q::ONE
    } else {
        q
    }
}

/// The style of `el` given its parent's: presentation attributes, then
/// matching stylesheet rules by specificity and order, then `style=""`.
pub fn compute(doc: &Doc, rules: &[Rule], el: u32, parent: &Style) -> Style {
    let mut s = parent.child_of();
    let Some(e) = doc.get(el) else { return s };
    if let Some(all) = &e.cascaded {
        // The page's cascade has been through its attributes and its rules, but for this one.
        if let Some(v) = e.attr("mask") {
            apply(&mut s, "mask", v);
        }
        for (n, v) in all {
            apply(&mut s, n, v);
        }
    } else {
        own_rules(doc, rules, el, e, &mut |n, v| apply(&mut s, n, v));
    }
    if let Some(v) = e.attr("xml:space").or_else(|| e.attr("space")) {
        s.keeps_spaces = v == "preserve";
    }
    s
}

/// What the element's own document says of it, the last word last.
fn own_rules(doc: &Doc, rules: &[Rule], el: u32, e: &El, say: &mut dyn FnMut(&str, &str)) {
    for (n, v) in &e.attrs {
        if PRESENTATION.contains(&n.as_str()) {
            say(n, v);
        }
    }
    let mut hits: Vec<&Rule> = rules.iter().filter(|r| r.matches(doc, el)).collect();
    hits.sort_by_key(|r| (r.specificity, r.order));
    for r in hits {
        for (n, v) in &r.decls {
            say(n, v);
        }
    }
    if let Some(st) = e.attr("style") {
        for (n, v) in parse_decls(st) {
            say(&n, &v);
        }
    }
}

/// A number list attribute, for `viewBox` and the like.
pub fn numbers(v: Option<&str>) -> Vec<Q> {
    v.map(number_list).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::super::css::parse_sheet;
    use super::super::xml;
    use super::*;

    #[test]
    fn cascade_order_is_attr_then_sheet_then_style_attr() {
        let doc = xml::parse(
            "<svg><style>.a{fill:green} #x{fill:blue}</style>\
             <rect id='x' class='a' fill='red' stroke='#00f' style='stroke:none'/></svg>",
        )
        .unwrap();
        let mut rules = Vec::new();
        parse_sheet(&doc.els[1].text, &mut rules);
        let root = Style::initial([1, 2, 3, 255]);
        let s = compute(&doc, &rules, 2, &root);
        assert_eq!(s.fill, Paint::Color(Color::Rgba([0, 0, 255, 255])));
        assert_eq!(s.stroke, Paint::None);
        assert_eq!(s.color, [1, 2, 3, 255]);
    }

    #[test]
    fn inheritance_and_resets() {
        let mut p = Style::initial([0, 0, 0, 255]);
        apply(&mut p, "opacity", "50%");
        apply(&mut p, "fill", "red");
        let c = p.child_of();
        assert_eq!(c.opacity, Q::ONE);
        assert_eq!(c.fill, p.fill);
    }

    #[test]
    fn paints_never_follow_external_urls() {
        assert_eq!(
            parse_paint("url(http://x/y.svg#a) red"),
            Some(Paint::Color(Color::Rgba([255, 0, 0, 255])))
        );
        assert_eq!(parse_paint("url(http://x/y.svg#a)"), Some(Paint::None));
        assert_eq!(
            parse_paint("url('#g') none"),
            Some(Paint::Url("g".into(), Some(None)))
        );
        assert_eq!(parse_paint("garbage"), None);
        assert_eq!(clip_ref("url(#c)"), Some("c".into()));
        assert!(matches!(
            polygon("polygon(evenodd, 0 0, 50% 0px, 50% 100%)"),
            Some(Clip::Polygon { even_odd: true, points }) if points.len() == 3
        ));
        for bad in [
            "polygon(0)",
            "polygon(0 0 0, 1 1 1)",
            "polygon(0 0",
            "circle(1px)",
        ] {
            assert_eq!(polygon(bad), None, "{bad}");
        }
        assert_eq!(clip_ref("url(file:///etc/passwd)"), None);
    }
}
