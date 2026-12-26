//! What the cascade gives an element of an inline `<svg>`, as declarations for
//! `px-image`, which draws it (ADR 049).
//!
//! Only what differs from what the element would have anyway is said: the inherited
//! properties when they are another than the parent's, the others when they are another
//! than their initial value. So an element that is drawn in another place, by a `<use>`,
//! inherits from that place. What it says with a `var()` in an attribute or its `style` is
//! that of the place too ([`Place::For`]), because sites give their icons colours that way.

use px_dom::NodeId;
use style::computed_values::white_space_collapse::T as WhiteSpaceCollapse;
use style::dom::TElement;
use style::properties::ComputedValues;
use style::values::computed::Color;
use style::values::computed::url::ComputedUrl;
use style::values::generics::basic_shape::{GenericBasicShape, GenericClipPath};
use style::values::generics::image::GenericImage;
use style::values::generics::svg::{SVGPaintFallback, SVGPaintKind};
use style_traits::ToCss;

use crate::dom::StyleElement;
use crate::view::Dom;

/// The presentation attributes that are hints to the cascade ([`crate::hints`]).
pub(crate) const HINTS: [&str; 38] = [
    "transform-origin",
    "transform-box",
    "fill",
    "fill-opacity",
    "fill-rule",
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
    "overflow",
    "clip-path",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "letter-spacing",
    "text-anchor",
    "dominant-baseline",
    "alignment-baseline",
    "paint-order",
    "clip-rule",
    "stop-color",
    "stop-opacity",
    "vector-effect",
    "filter",
    "flood-color",
    "flood-opacity",
    "color-interpolation-filters",
    "marker-start",
    "marker-mid",
    "marker-end",
];

/// Declarations: a property and its value.
pub type Declarations = Vec<(&'static str, String)>;

fn color(c: &Color, style: &ComputedValues) -> String {
    if matches!(c, Color::CurrentColor) {
        return "currentcolor".to_owned();
    }
    let now = style.get_inherited_text().clone_color();
    let [r, g, b, a] = crate::paint::rgba(c.resolve_to_absolute(&now));
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

/// The part of the document that it names, if it does.
fn reference(url: &ComputedUrl) -> Option<String> {
    let id = match url {
        ComputedUrl::Valid(url) => url.fragment()?.to_owned(),
        ComputedUrl::Invalid(text) => text.strip_prefix('#')?.to_owned(),
    };
    let odd = |c: char| matches!(c, ')' | '"' | '\'' | '\\') || c.is_whitespace();
    (!id.is_empty() && !id.contains(odd)).then(|| format!("url(#{id})"))
}

fn paint(p: &style::values::computed::SVGPaint, style: &ComputedValues) -> String {
    match &p.kind {
        SVGPaintKind::Color(c) => color(c, style),
        SVGPaintKind::PaintServer(url) => {
            let or = match &p.fallback {
                SVGPaintFallback::Unset => String::new(),
                SVGPaintFallback::None => " none".to_owned(),
                SVGPaintFallback::Color(c) => format!(" {}", color(c, style)),
            };
            reference(url).map_or_else(|| "none".to_owned(), |r| r + &or)
        }
        _ => "none".to_owned(),
    }
}

/// Where an element is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// It is the `<svg>` itself: a box of the page, which is hidden, faded and clipped as
    /// every box is.
    Outermost,
    /// Where it is.
    Here,
    /// Where this `<use>` is.
    For(NodeId),
}

/// The longest text that is made of one with a `var()`, and how many may be in each other.
const MAX_PUT: usize = 1024;
const MAX_DEPTH: usize = 8;

/// `text` with what `of` says in the place of each `var()`. `None` when that is nothing.
fn put(text: &str, of: &dyn Fn(&str) -> Option<String>, depth: usize) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("var(") {
        out.push_str(rest.get(..at)?);
        let inner = rest.get(at + 4..)?;
        let mut open = 1;
        let end = inner.bytes().position(|b| {
            open += i32::from(b == b'(') - i32::from(b == b')');
            open == 0
        })?;
        let (name, or) = match inner.get(..end)?.split_once(',') {
            Some((name, or)) => (name, Some(or)),
            None => (inner.get(..end)?, None),
        };
        let now = match of(name.trim().strip_prefix("--")?) {
            Some(value) => value,
            None => put(or.filter(|_| depth < MAX_DEPTH)?, of, depth + 1)?,
        };
        out.push_str(now.trim());
        rest = inner.get(end + 1..)?;
        if out.len() > MAX_PUT {
            return None;
        }
    }
    out.push_str(rest);
    Some(out)
}

/// What is said of an element with a `var()` that means another thing where `user` is.
/// Rules are not looked at: only the element itself says that it is made to be used so.
fn put_for(dom: Dom<'_>, node: NodeId, user: NodeId, out: &mut Declarations) -> Option<()> {
    let element = StyleElement::new(dom.node(node)?)?;
    let user = StyleElement::new(dom.node(user)?)?;
    let (data, there) = (element.borrow_data()?, user.borrow_data()?);
    let (here, there) = (data.styles.get_primary()?, there.styles.get_primary()?);
    let known = |n: &str| HINTS.iter().find(|h| h.eq_ignore_ascii_case(n)).copied();
    let mut said: Vec<(&'static str, &str)> = Vec::new();
    for a in element.attrs() {
        if &*a.name.local == "style" {
            let parts = a.value.split(';').filter_map(|d| d.split_once(':'));
            said.extend(parts.filter_map(|(n, v)| Some((known(n.trim())?, v.trim()))));
        } else if let Some(n) = known(&a.name.local) {
            said.insert(0, (n, a.value.trim()));
        }
    }
    for (name, text) in said {
        if !text.contains("var(") {
            continue;
        }
        let of = |style: &ComputedValues, name: &str| {
            let name = style::custom_properties::Name::from(name);
            let all = style.custom_properties();
            let value = all
                .inherited
                .get(&name)
                .or_else(|| all.non_inherited.get(&name))?;
            Some(value.to_css_string())
        };
        let (was, is) = (
            put(text, &|n| of(here, n), 0),
            put(text, &|n| of(there, n), 0),
        );
        if let Some(is) = is.filter(|is| Some(is) != was.as_ref()) {
            out.push((name, is));
        }
    }
    Some(())
}

/// What its letters look like, where that is another thing than around it.
fn letters(own: &ComputedValues, around: Option<&ComputedValues>, out: &mut Declarations) {
    let mut say = |name: &'static str, of: &dyn Fn(&ComputedValues) -> String| {
        let now = of(own);
        if around.map(of).as_ref() != Some(&now) {
            out.push((name, now));
        }
    };
    let (is, was) = (own.get_font(), around.map(|a| a.get_font()));
    if was.is_none_or(|w| !std::ptr::eq(w, is)) {
        say("font-family", &|s| {
            s.get_font().clone_font_family().to_css_string()
        });
        say("font-size", &|s| {
            s.get_font().clone_font_size().to_css_string()
        });
        say("font-weight", &|s| {
            s.get_font().clone_font_weight().to_css_string()
        });
        say("font-style", &|s| {
            s.get_font().clone_font_style().to_css_string()
        });
    }
    say("letter-spacing", &|s| {
        s.get_inherited_text()
            .clone_letter_spacing()
            .to_css_string()
    });
    say(
        "white-space",
        &|s| match s.get_inherited_text().clone_white_space_collapse() {
            WhiteSpaceCollapse::Collapse => "normal".to_owned(),
            _ => "pre".to_owned(),
        },
    );
}

/// What the rules say of its shape and place, where that is another thing than nothing.
fn shape(own: &ComputedValues, out: &mut Declarations) {
    use style::values::computed::length_percentage::LengthPercentage as Length;
    let is = own.get_svg();
    let none = <Length as style::Zero>::zero();
    let at = [
        ("x", is.clone_x()),
        ("y", is.clone_y()),
        ("cx", is.clone_cx()),
        ("cy", is.clone_cy()),
        ("r", is.clone_r().0),
    ];
    for (name, value) in at {
        if value != none {
            out.push((name, value.to_css_string()));
        }
    }
    for (name, value) in [("rx", is.clone_rx()), ("ry", is.clone_ry())] {
        if !value.is_auto() {
            out.push((name, value.to_css_string()));
        }
    }
    let path = is.clone_d();
    if path != style::values::computed::DProperty::none() {
        out.push(("d", path.to_css_string()));
    }
    let room = own.get_position();
    for (name, value) in [
        ("width", room.clone_width()),
        ("height", room.clone_height()),
    ] {
        if !value.is_auto() {
            out.push((name, value.to_css_string()));
        }
    }
    let moved = crate::paint::moves(own);
    let around = own.clone_transform_origin();
    // Its corner is what it is turned around when nobody says (css-transforms-1, 4.1).
    let (x, y) = (
        around.horizontal.to_css_string(),
        around.vertical.to_css_string(),
    );
    if (x.as_str(), y.as_str()) != ("0px", "0px") {
        out.push(("transform-origin", format!("{x} {y}")));
    }
    if let Some(m) = moved {
        let name = if own.clone_transform().0.is_empty() {
            "moved-with"
        } else {
            "moved"
        };
        let m = m.map(|n| format!("{n:.6}"));
        out.push((name, m.join(" ")));
    }
}

/// See the module documentation. `None` for an element that has no style, because nothing
/// around it is shown.
#[must_use]
pub fn declarations(dom: Dom<'_>, node: NodeId, place: Place) -> Option<Declarations> {
    let outermost = place == Place::Outermost;
    let element = StyleElement::new(dom.node(node)?)?;
    let data = element.borrow_data()?;
    let own: &ComputedValues = data.styles.get_primary()?;
    let around = if outermost {
        None
    } else {
        element.traversal_parent()
    };
    let around = around.as_ref().and_then(TElement::borrow_data);
    let around: Option<&ComputedValues> = around
        .as_ref()
        .and_then(|d| d.styles.get_primary())
        .map(|s| &**s);
    let mut out = Declarations::new();
    let is = own.get_inherited_svg();
    let was = around.map(|a| a.get_inherited_svg());
    if was.is_none_or(|w| !std::ptr::eq(w, is)) {
        macro_rules! say {
            ($name:literal, $get:ident, $text:expr) => {
                let value = is.$get();
                if was.is_none_or(|w| w.$get() != value) {
                    let text: String = $text(&value);
                    out.push(($name, text));
                }
            };
        }
        say!("fill", clone_fill, |v| paint(v, own));
        say!("fill-opacity", clone_fill_opacity, ToCss::to_css_string);
        say!("fill-rule", clone_fill_rule, ToCss::to_css_string);
        say!("stroke", clone_stroke, |v| paint(v, own));
        say!("stroke-opacity", clone_stroke_opacity, ToCss::to_css_string);
        say!("stroke-width", clone_stroke_width, ToCss::to_css_string);
        say!("stroke-linecap", clone_stroke_linecap, ToCss::to_css_string);
        say!(
            "stroke-linejoin",
            clone_stroke_linejoin,
            ToCss::to_css_string
        );
        say!(
            "stroke-miterlimit",
            clone_stroke_miterlimit,
            ToCss::to_css_string
        );
        say!(
            "stroke-dasharray",
            clone_stroke_dasharray,
            ToCss::to_css_string
        );
        say!(
            "stroke-dashoffset",
            clone_stroke_dashoffset,
            ToCss::to_css_string
        );
    }
    let text = own.get_inherited_text().clone_color();
    if around.is_some_and(|a| a.get_inherited_text().clone_color() != text) {
        let [r, g, b, a] = crate::paint::rgba(text);
        out.push(("color", format!("#{r:02x}{g:02x}{b:02x}{a:02x}")));
    }
    letters(own, around, &mut out);
    out.extend(crate::lacking::in_svg(own, around));
    let seen = own.get_inherited_box().clone_visibility();
    if around.is_some_and(|a| a.get_inherited_box().clone_visibility() != seen) {
        out.push(("visibility", seen.to_css_string()));
    }
    if !outermost {
        let opacity = own.get_effects().clone_opacity();
        if opacity != 1.0 {
            out.push(("opacity", opacity.to_css_string()));
        }
        if own.get_box().clone_display().is_none() {
            out.push(("display", "none".to_owned()));
        }
        let name = dom.arena().get(node).and_then(|n| n.element_name());
        let cuts = |name: &str| matches!(name, "svg" | "symbol" | "marker");
        if name.is_some_and(|n| cuts(&n.local))
            && own.get_box().clone_overflow_x() == style::values::computed::Overflow::Visible
        {
            out.push(("overflow", "visible".to_owned()));
        }
        shape(own, &mut out);
        if let GenericClipPath::Url(url) = own.get_svg().clone_clip_path()
            && let Some(url) = reference(&url)
        {
            out.push(("clip-path", url));
        }
        out.extend(crate::lacking::filter(own).map(|f| ("filter", f)));
        // The first of its layers alone.
        if let Some(GenericImage::Url(url)) = own.get_svg().clone_mask_image().0.first()
            && let Some(url) = reference(url)
        {
            out.push(("mask", url));
        }
        if let GenericClipPath::Shape(shape, _) = own.get_svg().clone_clip_path()
            && matches!(*shape, GenericBasicShape::Polygon(_))
        {
            out.push(("clip-path", shape.to_css_string()));
        }
    }
    if let Place::For(user) = place {
        put_for(dom, node, user, &mut out);
    }
    Some(out)
}
