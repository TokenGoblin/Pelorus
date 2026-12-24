//! A tree back to text (HTML, "serializing HTML fragments").

use crate::arena::Arena;
use crate::handle::NodeId;
use crate::node::{Node, NodeData};

/// Elements with no contents and no end tag.
pub(crate) const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// Elements whose text is written as it is.
const RAW: &[&str] = &[
    "style",
    "script",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
    "noscript",
];

enum Step {
    Open(NodeId),
    Close(String),
}

/// The markup of what is in a node: `innerHTML`.
pub fn html_of(arena: &Arena, id: NodeId) -> String {
    let mut out = String::new();
    write(arena, contents(arena, id), &mut out);
    out
}

/// The markup of the node itself: `outerHTML`.
pub fn outer_html_of(arena: &Arena, id: NodeId) -> String {
    let mut out = String::new();
    write(arena, vec![id], &mut out);
    out
}

/// The text of every text node in it, joined: `textContent`.
pub fn text_of(arena: &Arena, id: NodeId) -> String {
    let own = arena.get(id).and_then(Node::text);
    let mut out = own.map_or(String::new(), ToString::to_string);
    for n in arena.descendants(id).filter(|n| *n != id) {
        if let Some(t) = arena.get(n).and_then(Node::text) {
            out.push_str(t);
        }
    }
    out
}

pub(crate) fn contents(arena: &Arena, id: NodeId) -> Vec<NodeId> {
    let from = match arena.get(id).map(Node::data) {
        Some(NodeData::Element {
            template_contents: Some(c),
            ..
        }) => *c,
        _ => id,
    };
    arena.children(from).unwrap_or_default()
}

fn write(arena: &Arena, nodes: Vec<NodeId>, out: &mut String) {
    let mut todo: Vec<Step> = nodes.into_iter().rev().map(Step::Open).collect();
    while let Some(step) = todo.pop() {
        let id = match step {
            Step::Open(id) => id,
            Step::Close(name) => {
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
                continue;
            }
        };
        let Some(node) = arena.get(id) else { continue };
        match node.data() {
            NodeData::Element { name, attrs, .. } => {
                let tag = match &name.prefix {
                    Some(p) if !is_known(&name.ns) => format!("{p}:{}", name.local),
                    _ => name.local.to_string(),
                };
                out.push('<');
                out.push_str(&tag);
                for a in attrs {
                    out.push(' ');
                    if let Some(p) = &a.name.prefix {
                        out.push_str(p);
                        out.push(':');
                    }
                    out.push_str(&a.name.local);
                    out.push_str("=\"");
                    escape(&a.value, true, out);
                    out.push('"');
                }
                out.push('>');
                if is_html(&name.ns) && VOID.contains(&&*name.local) {
                    continue;
                }
                todo.push(Step::Close(tag));
                todo.extend(contents(arena, id).into_iter().rev().map(Step::Open));
            }
            NodeData::Text { contents } => {
                let raw = node
                    .parent()
                    .and_then(|p| arena.get(p))
                    .and_then(Node::element_name)
                    .is_some_and(|n| is_html(&n.ns) && RAW.contains(&&*n.local));
                if raw {
                    out.push_str(contents);
                } else {
                    escape(contents, false, out);
                }
            }
            NodeData::Comment { contents } => {
                out.push_str("<!--");
                out.push_str(contents);
                out.push_str("-->");
            }
            NodeData::ProcessingInstruction { target, contents } => {
                out.push_str("<?");
                out.push_str(target);
                out.push(' ');
                out.push_str(contents);
                out.push('>');
            }
            NodeData::Doctype { name, .. } => {
                out.push_str("<!DOCTYPE ");
                out.push_str(name);
                out.push('>');
            }
            NodeData::Document | NodeData::Fragment => {
                todo.extend(contents(arena, id).into_iter().rev().map(Step::Open));
            }
        }
    }
}

fn is_html(ns: &str) -> bool {
    ns == "http://www.w3.org/1999/xhtml"
}

fn is_known(ns: &str) -> bool {
    is_html(ns) || ns == "http://www.w3.org/2000/svg" || ns == "http://www.w3.org/1998/Math/MathML"
}

fn escape(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}
