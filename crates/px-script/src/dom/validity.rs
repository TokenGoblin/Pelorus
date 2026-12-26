//! What is wrong with what is in a form (HTML "constraints"): `checkValidity` and its like.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult};
use px_dom::NodeId;
use px_dom::form::Flaw;

use super::events::{self, Fired};
use super::host::{self, ValidityState};
use super::{H, Held, Holds, Kind, Page, R, boa};

impl Page {
    /// What is wrong with a control, and what to say of it. `None` when nobody checks it.
    pub(crate) fn flaws_of(&mut self, id: NodeId) -> Option<(Vec<Flaw>, String)> {
        self.flaws_in(id, false)
    }

    /// The same, `anyway` also of one that is not checked, like one that is disabled.
    fn flaws_in(&mut self, id: NodeId, anyway: bool) -> Option<(Vec<Flaw>, String)> {
        if self.arena.borrow().own(id).is_some() {
            return self.arena.borrow().own_flaws(id);
        }
        if self.is_shown(id) {
            self.hand_over();
            return self.outside.flaws(id, anyway);
        }
        // Nothing outside knows of it, and it is only looked at for what can be told from
        // its markup.
        let has = |name: &str| self.attribute_of(id, name).is_some();
        let kind = self.input_type(id);
        let idle = has("disabled") || has("readonly") || ["hidden", "button"].contains(&&*kind);
        if idle && !anyway
            || !["input", "select", "textarea"]
                .iter()
                .any(|n| self.is_html(id, n))
        {
            return None;
        }
        let required = has("required");
        let mut all = Vec::new();
        let mut says = String::new();
        if let Some(Held::Wrong(text)) = self.loose.get(&(id, Holds::Wrong))
            && !text.is_empty()
        {
            all.push(Flaw::Said);
            says.clone_from(text);
        }
        let held = self.text_held(id);
        let alone = px_dom::form::flaws_alone(
            &self.arena.borrow(),
            id,
            &held,
            crate::pattern::fits,
            anyway,
        );
        if let Some((more, why)) = alone {
            all.extend(more);
            if says.is_empty() {
                says = why;
            }
            return Some((all, says));
        }
        let empty = match kind.as_str() {
            _ if self.is_html(id, "select") => self.chosen(id).is_empty(),
            "checkbox" | "radio" => !self.is_on(id),
            _ => held.is_empty(),
        };
        if required && empty {
            all.push(Flaw::Missing);
            if says.is_empty() {
                "Fill this in.".clone_into(&mut says);
            }
        }
        Some((all, says))
    }

    /// Whether a control has this flaw.
    fn is_wrong(&mut self, this: H<ValidityState>, flaw: Flaw) -> R<bool> {
        let id = self.node(this)?;
        Ok(self
            .flaws_in(id, true)
            .is_some_and(|(all, _)| all.contains(&flaw)))
    }

    pub(super) fn is_checked<T>(&mut self, this: H<T>) -> R<bool> {
        let id = self.node(this)?;
        Ok(self.flaws_of(id).is_some())
    }

    pub(super) fn validity_of<T>(&mut self, this: H<T>) -> R<H<ValidityState>> {
        let id = self.node(this)?;
        Ok(Kind::Validity.on(id))
    }

    pub(super) fn complaint_of<T>(&mut self, this: H<T>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.flaws_of(id).map(|f| f.1).unwrap_or_default())
    }

    pub(super) fn say_wrong<T>(&mut self, this: H<T>, text: String) -> R<()> {
        let id = self.node(this)?;
        self.hold(id, Holds::Wrong, Held::Wrong(text));
        Ok(())
    }

    /// The controls to look at for `checkValidity()` on this element.
    fn checked_for(&mut self, id: NodeId) -> Vec<NodeId> {
        if self.is_html(id, "form") {
            let mut all = self.controls_of(id);
            all.extend(self.own_for(id));
            return all;
        }
        vec![id]
    }
}

/// Tell the page of the controls that will not do as they are. Returns those it leaves to
/// the browser.
pub(super) fn tell(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    wrong: Vec<NodeId>,
) -> JsResult<Vec<NodeId>> {
    let mut left = Vec::new();
    let event = Fired {
        cancelable: true,
        ..Fired::plain("invalid")
    };
    for id in wrong {
        if events::fire(ctx, page, Page::target_of(id), &event, true)? {
            left.push(id);
        }
    }
    Ok(left)
}

/// `checkValidity()`, and `reportValidity()` where the reader is told too.
pub(super) fn check<T>(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<T>,
    say: bool,
) -> JsResult<bool> {
    let wrong = {
        let mut p = page.borrow_mut();
        let id = p.node(this).map_err(|e| boa::host_error(ctx, e))?;
        let mut all = p.checked_for(id);
        all.retain(|c| p.flaws_of(*c).is_some_and(|f| !f.0.is_empty()));
        all
    };
    if wrong.is_empty() {
        return Ok(true);
    }
    let left = tell(ctx, page, wrong)?;
    if say && let Some(first) = left.first() {
        page.borrow_mut().outside.complain(*first);
    }
    Ok(false)
}

type State = H<ValidityState>;

impl host::ValidityStateHost for Page {
    fn value_missing(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Missing)
    }

    fn type_mismatch(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Kind)
    }

    fn pattern_mismatch(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Pattern)
    }

    fn too_long(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Long)
    }

    fn too_short(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Short)
    }

    fn range_underflow(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Under)
    }

    fn range_overflow(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Over)
    }

    fn step_mismatch(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Step)
    }

    fn bad_input(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Unread)
    }

    fn custom_error(&mut self, this: State) -> R<bool> {
        self.is_wrong(this, Flaw::Said)
    }

    fn valid(&mut self, this: State) -> R<bool> {
        let id = self.node(this)?;
        Ok(self
            .flaws_in(id, true)
            .is_none_or(|(all, _)| all.is_empty()))
    }
}
