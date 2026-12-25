//! From which side an element is read that says so only with what is in it: `dir=auto`, and
//! `<bdi>` (HTML section 3.2.6.4).

use px_dom::{Arena, NodeId};

/// Whether a letter is read from the right, if it has a side at all: the bidi classes R and
/// AL, and L.
fn side(c: char) -> Option<bool> {
    match u32::from(c) {
        // Arabic digits have none.
        0x0660..=0x0669 | 0x06dd | 0x06f0..=0x06f9 => None,
        0x200f => Some(true),
        0x200e => Some(false),
        0x0590..=0x08ff
        | 0xfb1d..=0xfdff
        | 0xfe70..=0xfefc
        | 0x1_0800..=0x1_0fff
        | 0x1_e800..=0x1_efff => c.is_alphabetic().then_some(true),
        _ => c.is_alphabetic().then_some(false),
    }
}

fn first(text: &str) -> Option<bool> {
    text.chars().find_map(side)
}

/// Whether element `id` is read from the right, if it goes by what is in it.
#[must_use]
pub fn from_the_right(arena: &Arena, id: NodeId) -> Option<bool> {
    let node = arena.get(id)?;
    let said = |n: &px_dom::Node| {
        let attr = n
            .attrs()?
            .iter()
            .find(|a| &*a.name.local == "dir" && a.name.ns == html5ever::ns!())?;
        let v = attr.value.trim();
        ["ltr", "rtl", "auto"]
            .into_iter()
            .find(|k| v.eq_ignore_ascii_case(k))
    };
    match said(node) {
        Some("auto") => {}
        None if node.is_html("bdi") => {}
        _ => return None,
    }
    if node.is_html("input") {
        let value = node.attrs()?.iter().find(|a| &*a.name.local == "value");
        return Some(value.and_then(|a| first(&a.value)) == Some(true));
    }
    let mut left: Vec<NodeId> = arena.child_ids(id).collect();
    left.reverse();
    while let Some(at) = left.pop() {
        let Some(n) = arena.get(at) else { continue };
        if let Some(found) = n.text().and_then(|t| first(t)) {
            return Some(found);
        }
        // What says it by itself, or is no text of the page, does not count.
        let apart = ["bdi", "script", "style", "textarea", "input"]
            .iter()
            .any(|name| n.is_html(name));
        if n.element_name().is_some()
            && (apart || said(n).is_some() || crate::generated::is_generated(arena, at))
        {
            continue;
        }
        let from = left.len();
        left.extend(arena.child_ids(at));
        if let Some(new) = left.get_mut(from..) {
            new.reverse();
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_letter_says_it() {
        let says = |html: &str| {
            let arena = px_dom::parse(&format!("<!DOCTYPE html><body>{html}")).arena;
            let of = |id: &NodeId| from_the_right(&arena, *id);
            let mut all = arena.descendants(arena.document());
            all.find_map(|id| of(&id))
        };
        assert_eq!(says("<p dir=auto>\u{5d0} a"), Some(true));
        assert_eq!(says("<p dir=AUTO>12 - <b>(\u{645})</b> a"), Some(true));
        assert_eq!(says("<p dir=auto>a \u{5d0}"), Some(false));
        assert_eq!(says("<p dir=auto>123"), Some(false));
        assert_eq!(says("<p dir=auto><b dir=ltr>a</b> <i>\u{5d0}"), Some(true));
        assert_eq!(says("<p dir=auto><script>a</script>\u{5d0}"), Some(true));
        assert_eq!(says("<bdi>\u{5d0}</bdi>"), Some(true));
        assert_eq!(says("<bdi dir=ltr>\u{5d0}</bdi>"), None);
        assert_eq!(says("<input dir=auto value='\u{5d0}'>"), Some(true));
        assert_eq!(says("<p>\u{5d0}"), None);
    }
}
