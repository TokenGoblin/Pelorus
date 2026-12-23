//! What the cascade gives an element of an inline `<svg>`, as declarations for
//! `px-image`, which draws it (ADR 049).
//!
//! Only what differs from what the element would have anyway is said: the inherited
//! properties when they are another than the parent's, the others when they are another
//! than their initial value. So an element that is drawn in another place, by a `<use>`,
//! inherits from that place.
//!
//! The engine does not know `clip-rule`, `stop-color` and `stop-opacity`. The picture reads
//! those from the markup itself.

use px_dom::NodeId;
use style::dom::TElement;
use style::properties::ComputedValues;
use style::values::computed::Color;
use style::values::computed::url::ComputedUrl;
use style::values::generics::basic_shape::GenericClipPath;
use style::values::generics::svg::{SVGPaintFallback, SVGPaintKind};
use style_traits::ToCss;

use crate::dom::StyleElement;
use crate::view::Dom;

/// The presentation attributes that are hints to the cascade ([`crate::hints`]).
pub(crate) const HINTS: [&str; 15] = [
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
    "clip-path",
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

/// See the module documentation. `None` for an element that has no style, because nothing
/// around it is shown. `outermost` is the `<svg>` itself: it is a box of the page, which is
/// hidden, faded and clipped as every box is.
#[must_use]
pub fn declarations(dom: Dom<'_>, node: NodeId, outermost: bool) -> Option<Declarations> {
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
        if let GenericClipPath::Url(url) = own.get_svg().clone_clip_path()
            && let Some(url) = reference(&url)
        {
            out.push(("clip-path", url));
        }
    }
    Some(out)
}
