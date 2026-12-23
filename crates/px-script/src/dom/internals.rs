//! What a script keeps of an element of its own for itself (HTML, "element internals").
//!
//! Not here: what `ARIAMixin` has, which is no more than a property of the object for now;
//! a file as the value for a form, which sends nothing; the state that comes back with a
//! page; and going through all states of a set.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult};
use px_dom::NodeId;
use px_dom::form::Flaw;
use px_dom::own::{Own, OwnValue};

use super::form_data::Value;
use super::host::{self, CustomStateSet, ElementInternals, FileOrUsvStringOrFormData};
use super::{H, Kind, Page, R, boa, dom, on, rt, validity};

impl Page {
    /// `element.attachInternals()`.
    pub(super) fn attach_internals(
        &mut self,
        this: H<host::HTMLElement>,
    ) -> R<H<ElementInternals>> {
        let id = self.node(this)?;
        let Some(for_forms) = self.custom.is_for_forms(id) else {
            return dom("NotSupportedError", "no script gave this element a meaning");
        };
        if self.arena.borrow().own(id).is_some() {
            return dom("NotSupportedError", "the internals were handed out before");
        }
        self.arena.borrow_mut().own_mut(id).for_forms = for_forms;
        Ok(Kind::Internals.on(id))
    }

    /// The element of internals that are for forms.
    fn for_forms(&self, this: H<ElementInternals>) -> R<NodeId> {
        let id = self.node(this)?;
        if self.arena.borrow().own(id).is_none_or(|o| !o.for_forms) {
            return dom("NotSupportedError", "this element is not for forms");
        }
        Ok(id)
    }

    /// The elements with a meaning of a script's own that are for this form.
    pub(super) fn own_for(&self, form: NodeId) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        let all = arena.with_own();
        all.filter(|id| arena.form_around(*id) == Some(form))
            .collect()
    }

    fn change_own(&mut self, id: NodeId, change: impl FnOnce(&mut Own)) {
        let is_new = {
            let mut arena = self.arena.borrow_mut();
            let own = arena.own_mut(id);
            let before = own.clone();
            change(own);
            *own != before
        };
        if is_new {
            self.changed();
        }
    }

    fn states_of(&self, this: H<CustomStateSet>) -> R<(NodeId, Vec<String>)> {
        let id = self.node(this)?;
        let states = self.arena.borrow().own(id).map(|o| o.states.clone());
        Ok((id, states.unwrap_or_default()))
    }
}

pub(super) fn check(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<ElementInternals>,
    say: bool,
) -> JsResult<bool> {
    let is = page.borrow().for_forms(this);
    is.map_err(|e| boa::host_error(ctx, e))?;
    validity::check(ctx, page, this, say)
}

impl host::ElementInternalsHost for Page {
    fn shadow_root(&mut self, this: H<ElementInternals>) -> R<Option<H<host::ShadowRoot>>> {
        let id = self.node(this)?;
        let shadow = self.arena.borrow().shadow_of(id);
        Ok(shadow.map(|s| on(s.root)))
    }

    fn form(&mut self, this: H<ElementInternals>) -> R<Option<H<host::HTMLFormElement>>> {
        let id = self.for_forms(this)?;
        Ok(self.arena.borrow().form_around(id).map(on))
    }

    fn will_validate(&mut self, this: H<ElementInternals>) -> R<bool> {
        let id = self.for_forms(this)?;
        Ok(self.flaws_of(id).is_some())
    }

    fn validity(&mut self, this: H<ElementInternals>) -> R<H<host::ValidityState>> {
        Ok(Kind::Validity.on(self.for_forms(this)?))
    }

    fn validation_message(&mut self, this: H<ElementInternals>) -> R<String> {
        let id = self.for_forms(this)?;
        let own = self.arena.borrow().own(id).map(|o| o.complaint.clone());
        Ok(own.unwrap_or_default())
    }

    fn labels(&mut self, this: H<ElementInternals>) -> R<H<host::NodeList>> {
        self.for_forms(this)?;
        self.labels_of(this)
    }

    fn states(&mut self, this: H<ElementInternals>) -> R<H<CustomStateSet>> {
        Ok(Kind::States.on(self.node(this)?))
    }

    fn set_form_value(
        &mut self,
        this: H<ElementInternals>,
        value: Option<FileOrUsvStringOrFormData>,
        _: Option<Option<FileOrUsvStringOrFormData>>,
    ) -> R<()> {
        let id = self.for_forms(this)?;
        let value = match value {
            None | Some(FileOrUsvStringOrFormData::File(_)) => None,
            Some(FileOrUsvStringOrFormData::UsvString(text)) => Some(OwnValue::Text(text)),
            Some(FileOrUsvStringOrFormData::FormData(all)) => {
                let all = self.entries_of(all)?.iter();
                let texts = all.filter_map(|e| match &e.value {
                    Value::Text(text) => Some((e.name.clone(), text.clone())),
                    Value::File(..) => None,
                });
                Some(OwnValue::All(texts.collect()))
            }
        };
        self.change_own(id, |own| own.value = value);
        Ok(())
    }

    fn set_validity(
        &mut self,
        this: H<ElementInternals>,
        flags: host::ValidityStateFlags,
        message: Option<String>,
        anchor: Option<H<host::HTMLElement>>,
    ) -> R<()> {
        let id = self.for_forms(this)?;
        let all = [
            (flags.value_missing, Flaw::Missing),
            (flags.type_mismatch, Flaw::Kind),
            (flags.pattern_mismatch, Flaw::Pattern),
            (flags.too_long, Flaw::Long),
            (flags.too_short, Flaw::Short),
            (flags.range_underflow, Flaw::Under),
            (flags.range_overflow, Flaw::Over),
            (flags.step_mismatch, Flaw::Step),
            (flags.bad_input, Flaw::Unread),
            (flags.custom_error, Flaw::Said),
        ];
        let flaws: Vec<Flaw> = all.iter().filter(|f| f.0).map(|f| f.1).collect();
        let complaint = message.filter(|_| !flaws.is_empty()).unwrap_or_default();
        if !flaws.is_empty() && complaint.is_empty() {
            return Err(rt::HostError::Type("what is wrong has to be said".into()));
        }
        if let Some(anchor) = anchor {
            let anchor = self.node(anchor)?;
            let is_in = anchor == id || {
                let arena = self.arena.borrow();
                arena.with_shadows(id).any(|n| n == anchor)
            };
            if !is_in {
                return dom("NotFoundError", "the anchor is not in the element");
            }
        }
        self.change_own(id, |own| {
            own.flaws = flaws;
            own.complaint = complaint;
        });
        Ok(())
    }
}

impl host::CustomStateSetHost for Page {
    fn size(&mut self, this: H<CustomStateSet>) -> R<u32> {
        let (_, states) = self.states_of(this)?;
        Ok(u32::try_from(states.len()).unwrap_or(u32::MAX))
    }

    fn add(&mut self, this: H<CustomStateSet>, value: String) -> R<H<CustomStateSet>> {
        let (id, states) = self.states_of(this)?;
        if !states.contains(&value) {
            self.change_own(id, |own| own.states.push(value));
        }
        Ok(this)
    }

    fn has(&mut self, this: H<CustomStateSet>, value: String) -> R<bool> {
        Ok(self.states_of(this)?.1.contains(&value))
    }

    fn delete(&mut self, this: H<CustomStateSet>, value: String) -> R<bool> {
        let (id, states) = self.states_of(this)?;
        self.change_own(id, |own| own.states.retain(|s| *s != value));
        Ok(states.contains(&value))
    }

    fn clear(&mut self, this: H<CustomStateSet>) -> R<()> {
        let (id, _) = self.states_of(this)?;
        self.change_own(id, |own| own.states.clear());
        Ok(())
    }
}
