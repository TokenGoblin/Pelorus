//! Form controls and style: how the state of a control reaches the selectors that ask
//! about it, and what a control looks like before a page says otherwise.
//!
//! [`States`] is stylo's `ElementState` for the elements that have any. It is built from
//! `px-dom`'s [`Forms`] and from what has the keyboard, handed to
//! [`StyleEngine::style_document_with`], and read back by `TElement::state` and by the
//! pseudo-classes. An element that is not in it has no state, which is right for
//! everything but `:read-only`: that is whatever is not `:read-write`.
//!
//! `:hover` and `:active` stay unmatched: each would be a new layout of the page with
//! every movement of the pointer until layout can redo a part of it.

use std::collections::BTreeMap;

use px_dom::form::Forms;
use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;
use style::servo_arc::Arc;
use stylo_dom::ElementState;

use crate::engine::StyleEngine;
use crate::view::{Dom, StyleRoot};

/// What the user-agent stylesheet says of form controls, for
/// [`StyleEngine::add_user_agent_stylesheet`].
///
/// Fields and buttons are boxes like any other, so a page that styles them gets what it
/// asked for. The outer sizes are the ones browsers have (a border and a padding of
/// three pixels between them), because pages are laid out around them. The parts CSS has
/// no words for (the tick, the dot, the arrow of a menu, the thumb of a range) are
/// drawn by `px-paint` while `appearance` is `auto`, which is what this sheet sets and
/// a page's `appearance: none` takes away.
pub const SHEET: &str = "input, button, select, textarea, meter, progress { \
       display: inline-block; appearance: auto; margin: 0; \
       font: 400 13.3333px/normal system-ui, sans-serif; letter-spacing: normal; \
       word-spacing: normal; text-transform: none; text-indent: 0; text-shadow: none; \
       text-align: start; color: #1b1b1f } \
     input, select, textarea { background: #fff; border: 1px solid #8a8a94; \
       border-radius: 6px; corner-shape: squircle; padding: 2px 3px } \
     textarea { font-family: monospace; white-space: pre-wrap; vertical-align: text-bottom } \
     button, select, input:is([type=submit], [type=reset], [type=button], [type=image], \
       [type=file], [type=checkbox], [type=radio], [type=search]) { box-sizing: border-box } \
     button, input:is([type=submit], [type=reset], [type=button], [type=file]) { \
       background: #ececf0; border: 1px solid #8a8a94; border-radius: 6px; \
       corner-shape: squircle; padding: 2px 7px; text-align: center } \
     select { padding: 2px 24px 2px 6px } \
     select:is([multiple], [size]:not([size='1'], [size='0'])) { padding: 2px 6px } \
     input:is([type=checkbox], [type=radio]) { width: 13px; height: 13px; border: 0; \
       padding: 0; background: none; border-radius: 4px; margin: 3px 3px 3px 4px } \
     input[type=radio] { border-radius: 50%; corner-shape: round; margin: 3px 3px 0 5px } \
     input[type=range] { border: 0; padding: 0; background: none; margin: 2px } \
     input[type=image] { border: 0; padding: 0; background: none } \
     meter, progress { width: 10em; height: 1em; vertical-align: -0.2em } \
     input:disabled, select:disabled, textarea:disabled, button:disabled { \
       color: #85858f; border-color: #c9c9d2 } \
     ::placeholder { color: #75757f } \
     :focus-visible { outline: 2px solid #0b57d0; outline-offset: 1px } \
     fieldset { display: block; margin: 0 2px; padding: 0.35em 0.75em 0.625em; \
       border: 1px solid #c9c9d2; border-radius: 10px; corner-shape: squircle; \
       min-inline-size: min-content } \
     legend { display: block; padding: 0 2px } \
     option, optgroup, datalist { display: none } \
     input[type=hidden] { display: none !important }";

/// What has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Focus {
    pub node: NodeId,
    /// Whether to show it: the reader got there with the keyboard, or it takes text.
    pub visible: bool,
}

/// The state of each element that has any.
#[derive(Clone, Debug, Default)]
pub struct States(BTreeMap<NodeId, ElementState>);

impl States {
    /// The states that `forms` and the keyboard focus give the elements of `arena`.
    #[must_use]
    pub fn of(arena: &Arena, forms: &Forms, focus: Option<Focus>) -> States {
        use ElementState as E;
        let mut out = BTreeMap::new();
        for id in forms.known() {
            let Some(t) = forms.traits(id) else { continue };
            let mut s = E::empty();
            let either = |v: Option<bool>, yes: E, no: E| match v {
                Some(true) => yes,
                Some(false) => no,
                None => E::empty(),
            };
            s |= either(t.disabled, E::DISABLED, E::ENABLED);
            s |= either(t.required, E::REQUIRED, E::OPTIONAL_);
            s |= either(t.valid, E::VALID, E::INVALID);
            if t.touched {
                s |= either(t.valid, E::USER_VALID, E::USER_INVALID);
            }
            for (on, flag) in [
                (t.checked, E::CHECKED),
                (t.indeterminate, E::INDETERMINATE),
                (t.writable, E::READWRITE),
                (t.placeholder_shown, E::PLACEHOLDER_SHOWN),
                (t.default, E::DEFAULT),
            ] {
                if on {
                    s |= flag;
                }
            }
            out.insert(id, s);
        }
        if let Some(f) = focus.filter(|f| arena.contains(f.node)) {
            let own = if f.visible {
                E::FOCUS | E::FOCUSRING
            } else {
                E::FOCUS
            };
            *out.entry(f.node).or_insert(E::empty()) |= own;
            for id in std::iter::once(f.node).chain(arena.ancestors(f.node)) {
                *out.entry(id).or_insert(E::empty()) |= E::FOCUS_WITHIN;
            }
        }
        States(out)
    }

    pub(crate) fn get(&self, id: NodeId) -> ElementState {
        self.0.get(&id).copied().unwrap_or(ElementState::empty())
    }
}

/// The style of a control's `::placeholder`, by control.
pub(crate) type Placeholders = BTreeMap<NodeId, Arc<ComputedValues>>;

impl StyleEngine {
    /// The `::placeholder` styles of the controls that show one.
    pub(crate) fn placeholders(
        &self,
        arena: &Arena,
        root: &StyleRoot,
        forms: &Forms,
    ) -> Placeholders {
        let shown: Vec<NodeId> = forms
            .controls()
            .iter()
            .filter(|c| !c.placeholder.is_empty())
            .map(|c| c.node)
            .collect();
        if shown.is_empty() {
            return Placeholders::new();
        }
        crate::view::with_dom(arena, root, |dom| {
            shown
                .into_iter()
                .filter_map(|id| Some((id, self.placeholder(dom, id)?)))
                .collect()
        })
        .unwrap_or_default()
    }

    fn placeholder(&self, dom: Dom<'_>, id: NodeId) -> Option<Arc<ComputedValues>> {
        use style::dom::TElement as _;
        let element = crate::dom::StyleElement::new(dom.node(id)?)?;
        let style = element.borrow_data()?.styles.get_primary()?.clone();
        let guard = self.shared_lock().read();
        self.stylist().lazily_compute_pseudo_element_style(
            &style::shared_lock::StylesheetGuards::same(&guard),
            element,
            &PseudoElement::Placeholder,
            style::stylist::RuleInclusion::All,
            &style,
            false,
            None,
        )
    }
}

/// What a control's text and its native parts are drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlStyle {
    pub color: [u8; 4],
    /// The placeholder's, with its opacity in it.
    pub placeholder: [u8; 4],
    pub caret: [u8; 4],
    /// `appearance` is not `none`: draw the parts CSS has no words for.
    pub native: bool,
    /// `visibility` is `visible`.
    pub visible: bool,
}

/// The [`ControlStyle`] of an element that has been styled.
#[must_use]
pub fn control_style(dom: Dom<'_>, id: NodeId) -> Option<ControlStyle> {
    use style::computed_values::visibility::T as Visibility;
    use style::dom::TElement as _;
    use style::values::computed::Appearance;
    use style::values::generics::color::GenericCaretColor;
    let element = crate::dom::StyleElement::new(dom.node(id)?)?;
    let style = element.borrow_data()?.styles.get_primary()?.clone();
    let text = |s: &ComputedValues| s.get_inherited_text().clone_color();
    let color = crate::paint::rgba(text(&style));
    let placeholder = dom.root().placeholder(id).map_or(color, |p| {
        let mut c = crate::paint::rgba(text(p));
        let opacity = p.get_effects().opacity.clamp(0.0, 1.0);
        c[3] = (f32::from(c[3]) * opacity).round() as u8;
        c
    });
    let GenericCaretColor(caret) = style.clone_caret_color();
    Some(ControlStyle {
        color,
        placeholder,
        caret: match caret {
            style::values::generics::color::GenericColorOrAuto::Color(c) => {
                crate::paint::rgba(c.resolve_to_absolute(&text(&style)))
            }
            style::values::generics::color::GenericColorOrAuto::Auto => color,
        },
        native: style.clone_appearance() != Appearance::None,
        visible: style.clone_visibility() == Visibility::Visible,
    })
}
