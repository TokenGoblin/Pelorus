//! What a script says of an element that it gave its meaning (HTML, "element internals"):
//! what goes with a form for it, what is wrong with that, and the states it is in.

use crate::form::Flaw;
use crate::{Arena, NodeId};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
    /// It is for forms, as its script says.
    pub for_forms: bool,
    /// For `:state()`.
    pub states: Vec<String>,
    pub value: Option<OwnValue>,
    pub flaws: Vec<Flaw>,
    /// What to say of those.
    pub complaint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnValue {
    /// This, under the `name` of the element.
    Text(String),
    /// Names and what goes with them.
    All(Vec<(String, String)>),
}

/// What a form has to know of such an element.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    pub node: NodeId,
    pub form: Option<NodeId>,
    pub entries: Vec<(String, String)>,
    /// `None` when nobody checks it.
    pub flaws: Option<(Vec<Flaw>, String)>,
}

impl Arena {
    #[must_use]
    pub fn own(&self, id: NodeId) -> Option<&Own> {
        self.own.get(&id)
    }

    /// Those that are for forms.
    pub fn with_own(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.own.iter().filter(|o| o.1.for_forms).map(|o| *o.0)
    }

    /// The same to change, which there is from then on.
    pub fn own_mut(&mut self, id: NodeId) -> &mut Own {
        self.own.entry(id).or_default()
    }

    /// What is wrong with such an element, and what to say of it. `None` when it is not for
    /// forms, or nobody checks it.
    #[must_use]
    pub fn own_flaws(&self, id: NodeId) -> Option<(Vec<Flaw>, String)> {
        let own = self.own(id).filter(|o| o.for_forms)?;
        let is_idle = self.is_own_off(id) || self.attribute(id, "readonly").is_some();
        (!is_idle).then(|| (own.flaws.clone(), own.complaint.clone()))
    }

    /// Whether it is disabled, by itself or by a set of fields around it.
    fn is_own_off(&self, id: NodeId) -> bool {
        self.attribute(id, "disabled").is_some()
            || self.ancestors(id).filter(|n| *n != id).any(|n| {
                self.get(n).is_some_and(|n| n.is_html("fieldset"))
                    && self.attribute(n, "disabled").is_some()
            })
    }

    /// The form that such an element is for: the one that it names, or the one it is in.
    #[must_use]
    pub fn form_around(&self, id: NodeId) -> Option<NodeId> {
        let is_form = |n: &NodeId| self.get(*n).is_some_and(|n| n.is_html("form"));
        let named = self.attribute(id, "form").filter(|_| self.is_in_page(id));
        let Some(named) = named else {
            return self.ancestors(id).filter(|n| *n != id).find(is_form);
        };
        let top = self.ancestors(id).last()?;
        let mut all = self.descendants(top);
        all.find(|n| self.attribute(*n, "id") == Some(named))
            .filter(is_form)
    }

    pub(crate) fn own_parts(&self) -> Vec<Part> {
        let all = self.own.iter().filter(|(_, own)| own.for_forms);
        all.filter(|(id, _)| self.is_in_page(**id))
            .map(|(id, own)| {
                let entries = match &own.value {
                    _ if self.is_own_off(*id) => Vec::new(),
                    None => Vec::new(),
                    Some(OwnValue::All(all)) => all.clone(),
                    Some(OwnValue::Text(text)) => {
                        let name = self.attribute(*id, "name").filter(|n| !n.is_empty());
                        name.map(|n| (n.to_owned(), text.clone()))
                            .into_iter()
                            .collect()
                    }
                };
                Part {
                    node: *id,
                    form: self.form_around(*id),
                    entries,
                    flaws: self.own_flaws(*id),
                }
            })
            .collect()
    }
}
