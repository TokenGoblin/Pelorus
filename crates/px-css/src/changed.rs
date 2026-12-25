//! What a change of an element's style is a change of.
//!
//! A page is styled anew when anything in it changes, and most of what comes out is what
//! was there before. Layout keeps what it has of a part of a page in which nothing that it
//! goes by is another ([`differs`]).

use crate::paint::{contains_fixed, is_decorated};
use style::computed_values::border_collapse::T as Collapse;
use style::properties::ComputedValues;
use style::selector_parser::RestyleDamage;

/// How far a change of style reaches, for layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Differs {
    /// Layout comes to the same, whatever it looks like.
    Not,
    /// The element and its boxes.
    Box,
    /// Everything in it too: a line through its text, or after how many lines that ends,
    /// is kept with the text.
    All,
}

/// Whether a line through the text around an element ends at it (CSS Text Decoration 3,
/// "2. Line Decoration").
fn apart(style: &ComputedValues) -> bool {
    use style::computed_values::position::T as Position;
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let display = style.clone_display();
    let atomic = matches!(display.outside(), DisplayOutside::Inline)
        && !matches!(display.inside(), DisplayInside::Flow);
    let out = matches!(style.clone_position(), Position::Absolute | Position::Fixed);
    atomic || out || style.get_box().float.is_floating()
}

/// What layout has to do again when a style that was `old` is `new`.
#[must_use]
pub fn differs(old: &ComputedValues, new: &ComputedValues) -> Differs {
    if core::ptr::eq(old, new) {
        return Differs::Not;
    }
    let below = |s: &ComputedValues| {
        let t = s.get_inherited_text();
        (
            t.text_underline_offset.clone(),
            t.text_underline_position,
            crate::lacking::line_clamp(s),
            crate::lacking::balances(s),
            crate::lacking::clones(s),
        )
    };
    if old.get_text() != new.get_text() || below(old) != below(new) || apart(old) != apart(new) {
        return Differs::All;
    }
    let found = RestyleDamage::compute_style_difference::<crate::dom::StyleElement<'_>>(old, new);
    // The borders that the cells of a table share are layout's, with their colors, which may
    // be that of the text.
    let told = |s: &ComputedValues| (s.clone_color(), s.get_border().clone());
    let shared =
        matches!(new.clone_border_collapse(), Collapse::Collapse) && told(old) != told(new);
    // A part of a line has a box when there is something to draw of it, and what is fixed to
    // the window is not where it is in something that is drawn as one.
    let boxes = |s: &ComputedValues| (is_decorated(s), contains_fixed(s));
    let boxed = !found.damage.is_empty() && boxes(old) != boxes(new);
    let cut = |s: &ComputedValues| {
        use crate::lacking::{breaks, fits_text, stays_whole};
        (breaks(s), stays_whole(s), fits_text(s))
    };
    let relayout = found.damage.contains(RestyleDamage::RELAYOUT);
    if old.effective_zoom != new.effective_zoom
        || relayout
        || shared
        || boxed
        || cut(old) != cut(new)
    {
        Differs::Box
    } else {
        Differs::Not
    }
}
