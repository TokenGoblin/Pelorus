//! Nodes and attributes by plain text: what the bindings and script work with.
//! Whoever parses has the tendrils and atoms of html5ever already; whoever is told a
//! tag name by a script has a string.

use html5ever::tendril::StrTendril;
use html5ever::{Attribute, LocalName, Namespace, Prefix, QualName};

use crate::arena::{Arena, TreeError};
use crate::handle::NodeId;
use crate::node::{Node, NodeData};

pub const HTML: &str = "http://www.w3.org/1999/xhtml";
pub const SVG: &str = "http://www.w3.org/2000/svg";
pub const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

/// A name, given its parts.
pub fn name_of(namespace: &str, prefix: Option<&str>, local: &str) -> QualName {
    QualName::new(
        prefix.map(Prefix::from),
        Namespace::from(namespace),
        LocalName::from(local),
    )
}

/// `prefix:local`, or `local`.
pub fn qualified(name: &QualName) -> String {
    match &name.prefix {
        Some(p) if !p.is_empty() => format!("{p}:{}", name.local),
        _ => name.local.to_string(),
    }
}

impl Arena {
    /// A new element, in no tree.
    pub fn new_element(&mut self, name: QualName) -> Result<NodeId, TreeError> {
        let template = &*name.local == "template" && &*name.ns == HTML;
        let template_contents = if template {
            Some(self.create(NodeData::Fragment)?)
        } else {
            None
        };
        self.create(NodeData::Element {
            name,
            attrs: Vec::new(),
            template_contents,
            script_already_started: false,
        })
    }

    /// A new text node, in no tree.
    pub fn new_text(&mut self, text: &str) -> Result<NodeId, TreeError> {
        let contents = StrTendril::from(text);
        self.create(NodeData::Text { contents })
    }

    /// The contents of a `<template>`.
    pub fn template_contents(&self, id: NodeId) -> Option<NodeId> {
        match self.get(id)?.data() {
            NodeData::Element {
                template_contents, ..
            } => *template_contents,
            _ => None,
        }
    }

    /// The value of the attribute with this qualified name.
    pub fn attribute(&self, id: NodeId, qualified_name: &str) -> Option<&str> {
        self.get(id)?.attribute(qualified_name)
    }

    /// Set an attribute that is in no namespace.
    pub fn set_plain_attribute(
        &mut self,
        id: NodeId,
        name: &str,
        value: &str,
    ) -> Result<(), TreeError> {
        self.set_attribute(id, name_of("", None, name), StrTendril::from(value))
    }

    /// The frames that the parser has made since this was last asked.
    pub fn take_frames(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.frames)
    }

    /// The elements with a name that a document has them by (`document.login`) which the parser
    /// has made since this was last asked.
    pub fn take_named(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.by_name)
    }

    /// The parser has read a control while it was in a form.
    pub(crate) fn give_form(&mut self, control: NodeId, form: NodeId) {
        self.given_forms.insert(control, form);
    }

    /// The form the parser gave a control (HTML, "form element pointer"), while the two are in
    /// one tree. A control in a form that a table broke apart is in its form by this and not by
    /// where it is in the tree.
    #[must_use]
    pub fn given_form(&self, control: NodeId) -> Option<NodeId> {
        let form = *self.given_forms.get(&control)?;
        let top = |id| self.ancestors(id).last().unwrap_or(id);
        (self.contains(form) && self.contains(control) && top(form) == top(control)).then_some(form)
    }

    /// Say that a `<script>` has had its turn.
    pub fn start_script(&mut self, id: NodeId) {
        self.set_started(id, true);
    }

    /// Say that a `<link>` has been turned on, which one to another look of the page has to be
    /// (HTML, "explicitly enabled").
    pub fn turn_on(&mut self, id: NodeId) {
        self.set_started(id, true);
    }

    /// Say that a `<script>` has its turn still to come.
    pub fn renew_script(&mut self, id: NodeId) {
        self.set_started(id, false);
    }

    fn set_started(&mut self, id: NodeId, to: bool) {
        if let Some(NodeData::Element {
            script_already_started,
            ..
        }) = self.get_mut(id).map(Node::data_mut)
        {
            *script_already_started = to;
        }
    }

    /// Say that a script has given an element its meaning ([`Node::is_defined`]).
    pub fn define(&mut self, id: NodeId) {
        if let Some(n) = self.get_mut(id) {
            n.set_defined();
        }
    }

    /// Move a tree of another arena into this one, in no tree here.
    pub fn take_from(&mut self, other: &Arena, id: NodeId) -> Result<NodeId, TreeError> {
        self.bring(other, id).map(|(root, _)| root)
    }

    /// [`Arena::take_from`], and what each node there is here. Shadow trees come along.
    pub fn bring(
        &mut self,
        other: &Arena,
        id: NodeId,
    ) -> Result<(NodeId, Vec<(NodeId, NodeId)>), TreeError> {
        let mut stack = Vec::new();
        let root = self.copy_node(other, id, &mut stack)?;
        let mut pairs = vec![(id, root)];
        let mut at = 0;
        loop {
            while let Some((from, to)) = stack.pop() {
                let copy = self.copy_node(other, from, &mut stack)?;
                self.append_child(to, copy)?;
                pairs.push((from, copy));
            }
            // The trees that hang on what has come so far.
            let Some((from, host)) = pairs.get(at).copied() else {
                return Ok((root, pairs));
            };
            at += 1;
            if let Some(shadow) = other.shadow_of(from) {
                let new = self.attach_shadow(host, shadow)?;
                pairs.push((shadow.root, new));
                let children = other.children(shadow.root).unwrap_or_default();
                stack.extend(children.into_iter().rev().map(|c| (c, new)));
            }
        }
    }

    fn copy_node(
        &mut self,
        other: &Arena,
        id: NodeId,
        stack: &mut Vec<(NodeId, NodeId)>,
    ) -> Result<NodeId, TreeError> {
        let node = other.get(id).ok_or(TreeError::NoSuchNode)?;
        let mut data = node.data().clone();
        let mut inside = Vec::new();
        if let NodeData::Element {
            template_contents: Some(contents),
            ..
        } = &mut data
        {
            inside = other.children(*contents).unwrap_or_default();
            *contents = self.create(NodeData::Fragment)?;
        }
        let made = self.create(data)?;
        let into = self.template_contents(made);
        let children = other.children(id).unwrap_or_default();
        stack.extend(children.into_iter().rev().map(|c| (c, made)));
        if let Some(into) = into {
            stack.extend(inside.into_iter().rev().map(|c| (c, into)));
        }
        Ok(made)
    }
}

impl Node {
    /// The value of the attribute with this qualified name.
    pub fn attribute(&self, qualified_name: &str) -> Option<&str> {
        self.attrs()?
            .iter()
            .find(|a| is_named(a, qualified_name))
            .map(|a| &*a.value)
    }

    /// Whether this is an HTML element with this name.
    pub fn is_html(&self, local: &str) -> bool {
        self.element_name()
            .is_some_and(|n| &*n.local == local && &*n.ns == HTML)
    }

    /// Whether a page can be in it: an `iframe`, a `frame` of a `frameset`, or an `object`
    /// or `embed` that has one.
    pub fn is_frame(&self) -> bool {
        self.is_html("iframe")
            || self.is_html("frame")
            || matches!(self.embeds(), Some((Embeds::Page, _)))
    }

    /// What an `<object>` or an `<embed>` has in it, and the address of that. It goes by what
    /// the markup says, and else by how the address ends: nobody is asked what it is. `None`
    /// for what needs a program of its own, in whose place an `<object>` has what is
    /// between its tags.
    pub fn embeds(&self) -> Option<(Embeds, &str)> {
        let name = match () {
            () if self.is_html("object") => "data",
            () if self.is_html("embed") => "src",
            () => return None,
        };
        let address = self.attribute(name)?.trim();
        let kind = self.attribute("type").unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        let kind = kind.to_ascii_lowercase();
        let is = match kind.as_str() {
            "" => by_ending(address, self.first_child().is_none())?,
            "text/html" | "application/xhtml+xml" => Embeds::Page,
            k if k.starts_with("image/") => Embeds::Picture,
            // It is not shown, but it can be saved from there, unless the page has something to
            // say in its place.
            "application/pdf" if self.first_child().is_none() => Embeds::Page,
            _ => return None,
        };
        (!address.is_empty()).then_some((is, address))
    }

    pub fn is_element(&self) -> bool {
        self.element_name().is_some()
    }
}

/// What an `<object>` or an `<embed>` has in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Embeds {
    Picture,
    Page,
}

fn by_ending(address: &str, bare: bool) -> Option<Embeds> {
    let start = |s: &str| address.get(..s.len()).unwrap_or_default();
    if start("data:").eq_ignore_ascii_case("data:") {
        let picture = start("data:image/").eq_ignore_ascii_case("data:image/");
        return picture.then_some(Embeds::Picture);
    }
    let path = address.split(['?', '#']).next().unwrap_or_default();
    // Without the name of the host, which has an ending of its own.
    let path = path.split_once("//").map_or(path, |(_, rest)| {
        rest.split_once('/').map_or("", |(_, path)| path)
    });
    let file = path.rsplit('/').next().unwrap_or_default();
    let Some((_, ending)) = file.rsplit_once('.') else {
        return Some(Embeds::Page);
    };
    match ending.to_ascii_lowercase().as_str() {
        "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" => {
            Some(Embeds::Picture)
        }
        "pdf" if bare => Some(Embeds::Page),
        "html" | "htm" | "xhtml" | "php" | "asp" | "aspx" | "jsp" => Some(Embeds::Page),
        _ => None,
    }
}

/// Whether the attribute has this qualified name.
pub fn is_named(a: &Attribute, qualified_name: &str) -> bool {
    match &a.name.prefix {
        Some(p) if !p.is_empty() => qualified_name
            .strip_prefix(&**p)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|rest| rest == &*a.name.local),
        _ => &*a.name.local == qualified_name,
    }
}
