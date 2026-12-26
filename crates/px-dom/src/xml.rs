//! XML to a tree and back (XML 1.0 with namespaces; DOM Parsing and Serialization, "XML
//! serialization"): what `DOMParser` reads icons and feeds with, and `XMLSerializer` writes.
//!
//! The text is a stranger's. Nothing outside it is asked for: a `<!DOCTYPE>` is not looked up,
//! and of what is declared in one only plain texts are known, which name nothing else and are
//! put in for so many bytes in all. Anything that is not well-formed ends the reading.

use std::collections::BTreeMap;

use html5ever::Attribute;
use html5ever::tendril::StrTendril;

use crate::arena::{Arena, TreeError};
use crate::handle::NodeId;
use crate::make::{HTML, name_of, qualified};
use crate::node::{Node, NodeData};
use crate::write::{VOID, contents};

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

/// How many bytes the texts that a document declares for itself may come to in it.
const MOST_DECLARED: usize = 1 << 20;

/// Why a text is no XML, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlError {
    /// From 1.
    pub line: usize,
    pub column: usize,
    pub what: &'static str,
}

impl std::fmt::Display for XmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.what
        )
    }
}

type Read<T> = Result<T, &'static str>;

struct Reader<'a> {
    text: &'a str,
    at: usize,
    arena: Arena,
    /// The elements that are open, with their names as written and how many namespaces were
    /// known outside.
    open: Vec<(NodeId, &'a str, usize)>,
    /// The namespaces that are known, the nearest last.
    spaces: Vec<(&'a str, String)>,
    /// Text that is not in the tree yet.
    pending: String,
    declared: BTreeMap<&'a str, String>,
    spent: usize,
    had_root: bool,
}

/// Read a document. What it is made of are the children of the arena's document.
pub fn read_xml(text: &str) -> Result<Arena, XmlError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let whole;
    let text = if text.contains('\r') {
        whole = text.replace("\r\n", "\n").replace('\r', "\n");
        &whole
    } else {
        text
    };
    let mut reader = Reader {
        text,
        at: 0,
        arena: Arena::new(),
        open: Vec::new(),
        spaces: Vec::new(),
        pending: String::new(),
        declared: BTreeMap::new(),
        spent: 0,
        had_root: false,
    };
    match reader.document() {
        Ok(()) => Ok(reader.arena),
        Err(what) => {
            let before = text.get(..reader.at).unwrap_or(text);
            let last = before.rsplit('\n').next().unwrap_or_default();
            Err(XmlError {
                line: before.matches('\n').count() + 1,
                column: last.chars().count() + 1,
                what,
            })
        }
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn starts_name(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | ':') || c >= '\u{c0}' && c != '\u{d7}'
}

fn in_name(c: char) -> bool {
    starts_name(c) || c.is_ascii_digit() || matches!(c, '-' | '.' | '\u{b7}')
}

/// Whether XML may have this character at all.
fn is_allowed(c: char) -> bool {
    c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}') || matches!(c, '\t' | '\n' | '\r')
}

/// A name in its two parts.
fn split(name: &str) -> Read<(Option<&str>, &str)> {
    let Some((prefix, local)) = name.split_once(':') else {
        return Ok((None, name));
    };
    if prefix.is_empty() || local.contains(':') || !local.starts_with(starts_name) {
        return Err("a name that cannot be one");
    }
    Ok((Some(prefix), local))
}

fn refused(_: TreeError) -> &'static str {
    "more than one page may have"
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        self.text.get(self.at..).unwrap_or_default()
    }

    fn eat(&mut self, what: &str) -> bool {
        let is = self.rest().starts_with(what);
        if is {
            self.at += what.len();
        }
        is
    }

    fn space(&mut self) -> bool {
        let rest = self.rest();
        let after = rest.trim_start_matches(is_space);
        self.at += rest.len() - after.len();
        after.len() < rest.len()
    }

    /// Everything up to `end`, which is passed too.
    fn up_to(&mut self, end: &str) -> Read<&'a str> {
        let rest = self.rest();
        let to = rest.find(end).ok_or("it ends too soon")?;
        self.at += to + end.len();
        let text = rest.get(..to).unwrap_or_default();
        if text.chars().all(is_allowed) {
            Ok(text)
        } else {
            Err("a character that XML does not have")
        }
    }

    fn name(&mut self) -> Read<&'a str> {
        let rest = self.rest();
        if !rest.starts_with(starts_name) {
            return Err("there should be a name");
        }
        let end = rest.find(|c| !in_name(c)).unwrap_or(rest.len());
        self.at += end;
        Ok(rest.get(..end).unwrap_or_default())
    }

    fn quoted(&mut self) -> Read<&'a str> {
        if self.eat("\"") {
            self.up_to("\"")
        } else if self.eat("'") {
            self.up_to("'")
        } else {
            Err("there should be a quotation mark")
        }
    }

    /// Put a text without its references at the end of `out`.
    fn plain(&mut self, text: &str, out: &mut String) -> Read<()> {
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('&') {
            out.push_str(before);
            let (name, after) = after.split_once(';').ok_or("an & that stands alone")?;
            let number = |digits: &str, base| {
                let c = u32::from_str_radix(digits, base)
                    .ok()
                    .and_then(char::from_u32);
                c.filter(|c| is_allowed(*c) && !digits.starts_with('+'))
                    .ok_or("a character that XML does not have")
            };
            match name {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    if let Some(hex) = name.strip_prefix("#x") {
                        out.push(number(hex, 16)?);
                    } else if let Some(digits) = name.strip_prefix('#') {
                        out.push(number(digits, 10)?);
                    } else {
                        let own = self.declared.get(name).ok_or("a name for no text")?;
                        self.spent += own.len();
                        if self.spent > MOST_DECLARED {
                            return Err("it says itself too often");
                        }
                        out.push_str(own);
                    }
                }
            }
            rest = after;
        }
        out.push_str(rest);
        Ok(())
    }

    fn document(&mut self) -> Read<()> {
        if self.rest().starts_with("<?xml")
            && !self.rest().get(5..).is_some_and(|r| r.starts_with(in_name))
        {
            self.up_to("?>")?;
        }
        while !self.rest().is_empty() {
            let from = self.at;
            if self.eat("<!--") {
                let text = self.up_to("-->")?;
                if text.contains("--") || text.ends_with('-') {
                    return Err("-- in a comment");
                }
                self.put(NodeData::Comment {
                    contents: StrTendril::from(text),
                })?;
            } else if self.eat("<![CDATA[") {
                if self.open.is_empty() {
                    return Err("text outside of the root element");
                }
                let text = self.up_to("]]>")?;
                self.pending.push_str(text);
            } else if self.eat("<?") {
                self.instruction()?;
            } else if self.eat("<!DOCTYPE") {
                self.doctype()?;
            } else if self.eat("</") {
                let name = self.name()?;
                self.space();
                if !self.eat(">") {
                    return Err("there should be a >");
                }
                self.put_text()?;
                let Some((_, _, spaces)) = self.open.pop().filter(|o| o.1 == name) else {
                    self.at = from;
                    return Err("the end of an element that is not open");
                };
                self.spaces.truncate(spaces);
            } else if self.eat("<") {
                self.element()?;
            } else {
                let rest = self.rest();
                let to = rest.find('<').unwrap_or(rest.len());
                let text = rest.get(..to).unwrap_or_default();
                if self.open.is_empty() {
                    if !text.chars().all(is_space) {
                        return Err("text outside of the root element");
                    }
                } else {
                    if text.contains("]]>") || !text.chars().all(is_allowed) {
                        return Err("a character that XML does not have");
                    }
                    let mut pending = std::mem::take(&mut self.pending);
                    let done = self.plain(text, &mut pending);
                    self.pending = pending;
                    done?;
                }
                self.at += to;
            }
        }
        if !self.open.is_empty() || !self.had_root {
            return Err("it ends too soon");
        }
        Ok(())
    }

    fn parent(&self) -> NodeId {
        let own = self.open.last().map(|o| o.0);
        let inside = own.and_then(|o| self.arena.template_contents(o));
        inside.or(own).unwrap_or_else(|| self.arena.document())
    }

    fn put_text(&mut self) -> Read<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let contents = StrTendril::from(std::mem::take(&mut self.pending));
        let text = self.arena.create(NodeData::Text { contents });
        let to = self.parent();
        self.arena
            .append_child(to, text.map_err(refused)?)
            .map_err(refused)
    }

    fn put(&mut self, data: NodeData) -> Read<NodeId> {
        self.put_text()?;
        let node = self.arena.create(data).map_err(refused)?;
        let to = self.parent();
        self.arena.append_child(to, node).map_err(refused)?;
        Ok(node)
    }

    fn instruction(&mut self) -> Read<()> {
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") || target.contains(':') {
            return Err("an instruction that cannot be there");
        }
        let apart = self.space();
        let contents = self.up_to("?>")?;
        if !apart && !contents.is_empty() {
            return Err("an instruction that cannot be there");
        }
        self.put(NodeData::ProcessingInstruction {
            target: StrTendril::from(target),
            contents: StrTendril::from(contents),
        })?;
        Ok(())
    }

    fn doctype(&mut self) -> Read<()> {
        if self.had_root || !self.space() {
            return Err("a DOCTYPE that cannot be there");
        }
        // There is one, and it is before the root element.
        let document = self.arena.document();
        let doctype = |n: NodeId| {
            let data = self.arena.get(n).map(Node::data);
            matches!(data, Some(NodeData::Doctype { .. }))
        };
        if self.arena.child_ids(document).any(doctype) {
            return Err("a DOCTYPE that cannot be there");
        }
        let name = self.name()?;
        self.space();
        let (mut public_id, mut system_id) = ("", "");
        if self.eat("PUBLIC") {
            self.space();
            public_id = self.quoted()?;
            self.space();
            system_id = self.quoted()?;
        } else if self.eat("SYSTEM") {
            self.space();
            system_id = self.quoted()?;
        }
        if public_id.contains('"') {
            return Err("a DOCTYPE that cannot be there");
        }
        self.space();
        if self.eat("[") {
            self.declarations()?;
            self.space();
        }
        if !self.eat(">") {
            return Err("there should be a >");
        }
        self.put(NodeData::Doctype {
            name: StrTendril::from(name),
            public_id: StrTendril::from(public_id),
            system_id: StrTendril::from(system_id),
        })?;
        Ok(())
    }

    /// What a document declares for itself, up to the `]`.
    fn declarations(&mut self) -> Read<()> {
        loop {
            self.space();
            if self.eat("]") {
                return Ok(());
            }
            if self.eat("<!--") {
                self.up_to("-->")?;
            } else if self.eat("<?") {
                self.up_to("?>")?;
            } else if self.eat("<!ENTITY") {
                self.space();
                if self.rest().starts_with('%') {
                    self.skip_declaration()?;
                    continue;
                }
                let name = self.name()?;
                self.space();
                if self.rest().starts_with(['"', '\'']) {
                    let text = self.quoted()?;
                    // One that names others, or has elements in it, is not known.
                    if !text.contains(['&', '%', '<']) {
                        self.declared.entry(name).or_insert_with(|| text.to_owned());
                    }
                }
                self.skip_declaration()?;
            } else if self.eat("<!") {
                self.skip_declaration()?;
            } else if self.eat("%") {
                self.up_to(";")?;
            } else {
                return Err("a declaration that is none");
            }
        }
    }

    /// The rest of a declaration.
    fn skip_declaration(&mut self) -> Read<()> {
        loop {
            let rest = self.rest();
            let to = rest.find(['>', '"', '\'']).ok_or("it ends too soon")?;
            self.at += to;
            if self.eat(">") {
                return Ok(());
            }
            self.quoted()?;
        }
    }

    fn space_of(&self, prefix: Option<&str>) -> Read<String> {
        if prefix == Some("xml") {
            return Ok(XML.to_owned());
        }
        let wanted = prefix.unwrap_or_default();
        let known = self.spaces.iter().rev().find(|(p, _)| *p == wanted);
        match (known, prefix) {
            (Some((_, ns)), _) => Ok(ns.clone()),
            (None, None) => Ok(String::new()),
            (None, Some(_)) => Err("a prefix that stands for nothing"),
        }
    }

    fn element(&mut self) -> Read<()> {
        if self.open.is_empty() && self.had_root {
            return Err("a second root element");
        }
        let name = self.name()?;
        let mut attrs: Vec<(&'a str, String)> = Vec::new();
        let outside = self.spaces.len();
        let empty = loop {
            let apart = self.space();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if !apart {
                return Err("there should be a space or a >");
            }
            let name = self.name()?;
            self.space();
            if !self.eat("=") {
                return Err("an attribute without a value");
            }
            self.space();
            let raw = self.quoted()?;
            if raw.contains('<') {
                return Err("a < in a value");
            }
            let mut value = String::with_capacity(raw.len());
            self.plain(&raw.replace(['\n', '\t'], " "), &mut value)?;
            if name == "xmlns" {
                self.spaces.push(("", value.clone()));
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                if value.is_empty() || matches!(prefix, "xmlns" | "xml") != (value == XML) {
                    return Err("a prefix that cannot be one");
                }
                self.spaces.push((prefix, value.clone()));
            }
            attrs.push((name, value));
        };
        let mut all: Vec<Attribute> = Vec::with_capacity(attrs.len());
        for (name, value) in attrs {
            let (prefix, local) = split(name)?;
            let ns = match prefix {
                Some("xmlns") => XMLNS.to_owned(),
                None if local == "xmlns" => XMLNS.to_owned(),
                None => String::new(),
                Some(_) => self.space_of(prefix)?,
            };
            let name = name_of(&ns, prefix, local);
            if all
                .iter()
                .any(|a| a.name.local == name.local && a.name.ns == name.ns)
            {
                return Err("an attribute that is there twice");
            }
            all.push(Attribute {
                name,
                value: StrTendril::from(value),
            });
        }
        let (prefix, local) = split(name)?;
        let ns = self.space_of(prefix)?;
        self.put_text()?;
        let to = self.parent();
        let element = self
            .arena
            .new_element(name_of(&ns, prefix, local))
            .map_err(refused)?;
        if local == "script" {
            // What is read here is not run, nor when it is put in a page.
            self.arena.start_script(element);
        }
        for a in all {
            self.arena
                .set_attribute(element, a.name, a.value)
                .map_err(refused)?;
        }
        self.arena.append_child(to, element).map_err(refused)?;
        self.had_root = true;
        if empty {
            self.spaces.truncate(outside);
        } else {
            self.open.push((element, name, outside));
        }
        Ok(())
    }
}

enum Step {
    Open(NodeId),
    /// The end of an element, and how many namespaces were known outside of it.
    Close(String, usize),
}

/// The namespaces that a text has said so far, the nearest last: a prefix and what it stands
/// for.
#[derive(Default)]
struct Said(Vec<(String, String)>);

impl Said {
    fn stands_for(&self, prefix: &str) -> &str {
        let known = self.0.iter().rev().find(|(p, _)| p == prefix);
        known.map_or(if prefix == "xml" { XML } else { "" }, |(_, ns)| ns)
    }

    /// The prefix that says this namespace here, the nearest one.
    fn prefix_for(&self, ns: &str) -> Option<String> {
        let mut all = self.0.iter().rev();
        let known = all.find(|(p, n)| !p.is_empty() && n == ns && self.stands_for(p) == ns);
        known.map(|(p, _)| p.clone())
    }
}

/// The XML of a node, or of a document. Every element says which namespace it is in where
/// that is not known from around it.
pub fn xml_of(arena: &Arena, id: NodeId) -> String {
    let mut out = String::new();
    let mut said = Said::default();
    let mut todo = vec![Step::Open(id)];
    while let Some(step) = todo.pop() {
        let id = match step {
            Step::Open(id) => id,
            Step::Close(name, outside) => {
                out.push_str(&format!("</{name}>"));
                said.0.truncate(outside);
                continue;
            }
        };
        let Some(node) = arena.get(id) else { continue };
        let inside = || contents(arena, id).into_iter().rev().map(Step::Open);
        match node.data() {
            NodeData::Element { name, attrs, .. } => {
                let outside = said.0.len();
                let tag = qualified(name);
                out.push('<');
                out.push_str(&tag);
                let own = name.prefix.as_deref().unwrap_or_default();
                let is_xmlns = |a: &Attribute| {
                    &*a.name.ns == XMLNS || a.name.prefix.is_none() && &*a.name.local == "xmlns"
                };
                for a in attrs.iter().filter(|a| is_xmlns(a)) {
                    let prefix = match &a.name.prefix {
                        Some(_) => a.name.local.to_string(),
                        None => String::new(),
                    };
                    // One that the element's own name says otherwise is not so any more.
                    if prefix == own && *a.value != *name.ns {
                        continue;
                    }
                    // Nor is there a need for one that is so already.
                    if prefix.is_empty() && *a.value == *said.stands_for("") {
                        continue;
                    }
                    out.push_str(&format!(" {}=\"", qualified(&a.name)));
                    escape(&a.value, true, &mut out);
                    out.push('"');
                    said.0.push((prefix, a.value.to_string()));
                }
                let say = |said: &mut Said, out: &mut String, prefix: &str, ns: &str| {
                    if said.stands_for(prefix) != ns {
                        out.push_str(" xmlns");
                        if !prefix.is_empty() {
                            out.push(':');
                            out.push_str(prefix);
                        }
                        out.push_str("=\"");
                        escape(ns, true, out);
                        out.push('"');
                        said.0.push((prefix.to_owned(), ns.to_owned()));
                    }
                };
                say(&mut said, &mut out, own, &name.ns);
                for (i, a) in attrs.iter().enumerate().filter(|(_, a)| !is_xmlns(a)) {
                    let mut written = qualified(&a.name);
                    if !a.name.ns.is_empty() {
                        let prefix = match a.name.prefix.as_deref() {
                            Some(p) if !p.is_empty() => p.to_owned(),
                            _ => {
                                let known = said.prefix_for(&a.name.ns);
                                known.unwrap_or_else(|| format!("ns{}", i + 1))
                            }
                        };
                        say(&mut said, &mut out, &prefix, &a.name.ns);
                        written = format!("{prefix}:{}", a.name.local);
                    }
                    out.push_str(&format!(" {written}=\""));
                    escape(&a.value, true, &mut out);
                    out.push('"');
                }
                let kids: Vec<Step> = inside().collect();
                let html = &*name.ns == HTML;
                if kids.is_empty() && (!html || VOID.contains(&&*name.local)) {
                    out.push_str(if html { " />" } else { "/>" });
                    said.0.truncate(outside);
                    continue;
                }
                out.push('>');
                todo.push(Step::Close(tag, outside));
                todo.extend(kids);
            }
            NodeData::Text { contents } => escape(contents, false, &mut out),
            NodeData::Comment { contents } => out.push_str(&format!("<!--{contents}-->")),
            NodeData::ProcessingInstruction { target, contents } => {
                out.push_str(&format!("<?{target} {contents}?>"));
            }
            NodeData::Doctype {
                name,
                public_id,
                system_id,
            } => {
                out.push_str(&format!("<!DOCTYPE {name}"));
                if !public_id.is_empty() {
                    out.push_str(&format!(" PUBLIC \"{public_id}\""));
                } else if !system_id.is_empty() {
                    out.push_str(" SYSTEM");
                }
                if !system_id.is_empty() {
                    let mark = if system_id.contains('"') { '\'' } else { '"' };
                    out.push_str(&format!(" {mark}{system_id}{mark}"));
                }
                out.push('>');
            }
            NodeData::Document | NodeData::Fragment => todo.extend(inside()),
        }
    }
    out
}

fn escape(text: &str, value: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if value => out.push_str("&quot;"),
            '\t' if value => out.push_str("&#9;"),
            '\n' if value => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}
