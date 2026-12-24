//! What a page says of the paper it is put on: `size` and `margin` in its `@page` rules
//! (CSS Paged Media 3).
//!
//! Only rules for all sheets count: neither `@page :first` nor a sheet with a name of its
//! own is told from the others. Of lengths those are read that need no element: absolute
//! ones, and parts of the paper for a margin.

use app_units::Au;
use px_dom::Arena;
use style::properties::ComputedValues;

use crate::view::{Dom, StyleRoot};

/// What the rules of a page come to. What none of them says is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paper {
    /// How wide and how high.
    pub size: Option<(Au, Au)>,
    /// The paper is to lie on its side, whatever size it is; `false` is upright.
    pub lies: Option<bool>,
    /// Top, right, bottom, left.
    pub margins: [Option<Margin>; 4],
}

/// The room at one edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Margin {
    Long(Au),
    /// Of the width of the paper, in 1/10000.
    Part(i32),
}

const SIDES: [&str; 4] = ["margin-top", "margin-right", "margin-bottom", "margin-left"];

/// The paper that has a name, in tenths of a millimetre.
const NAMED: [(&str, i32, i32); 10] = [
    ("a5", 1480, 2100),
    ("a4", 2100, 2970),
    ("a3", 2970, 4200),
    ("b5", 1760, 2500),
    ("b4", 2500, 3530),
    ("jis-b5", 1820, 2570),
    ("jis-b4", 2570, 3640),
    ("letter", 2159, 2794),
    ("legal", 2159, 3556),
    ("ledger", 2794, 4318),
];

fn of_tenths(v: i32) -> Au {
    Au::from_f64_px(f64::from(v) * 96.0 / 254.0)
}

/// A length without anything that it would have to be of.
fn length(text: &str) -> Option<Au> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let v: f64 = digits.parse().ok()?;
    let px = match text.get(digits.len()..)?.to_ascii_lowercase().as_str() {
        "px" => 1.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        // As at the root of a page that says nothing.
        "em" | "rem" => 16.0,
        "" if v == 0.0 => 1.0,
        _ => return None,
    };
    v.is_finite().then(|| Au::from_f64_px(v * px))
}

impl Paper {
    /// `size: 4in 6in`, `letter landscape`, `auto`.
    fn read_size(&mut self, text: &str) {
        let (mut size, mut lies) = (None, None);
        let mut lengths = Vec::new();
        for word in text.split_ascii_whitespace() {
            let word = word.to_ascii_lowercase();
            match &*word {
                "auto" => {}
                "landscape" => lies = Some(true),
                "portrait" => lies = Some(false),
                _ => match NAMED.iter().find(|n| n.0 == word) {
                    Some((_, w, h)) => size = Some((of_tenths(*w), of_tenths(*h))),
                    None => match length(&word) {
                        Some(l) if l > Au(0) => lengths.push(l),
                        // A declaration that cannot be read says nothing.
                        _ => return,
                    },
                },
            }
        }
        match *lengths {
            [] => {}
            [both] if size.is_none() => size = Some((both, both)),
            [w, h] if size.is_none() => size = Some((w, h)),
            _ => return,
        }
        if let (Some((w, h)), Some(lies)) = (&mut size, lies)
            && lies != (*w > *h)
        {
            std::mem::swap(w, h);
        }
        (self.size, self.lies) = (size, lies);
    }
}

fn margin(text: &str) -> Option<Margin> {
    if let Some(part) = text.strip_suffix('%') {
        let part: f64 = part.parse().ok()?;
        return Some(Margin::Part((part * 100.0) as i32));
    }
    length(text).map(Margin::Long)
}

/// What a page says of the paper it is put on.
#[must_use]
pub fn paper(arena: &Arena, root: &StyleRoot) -> Paper {
    let of = |dom: Dom<'_>| {
        let mut all = arena.children(arena.document()).into_iter().flatten();
        let node = all.find_map(|n| crate::dom::StyleElement::new(dom.node(n)?))?;
        let style = style::dom::TElement::borrow_data(&node)?;
        Some(paper_of(style.styles.primary()))
    };
    crate::view::with_dom(arena, root, of)
        .flatten()
        .unwrap_or_default()
}

fn paper_of(root: &ComputedValues) -> Paper {
    let said = |what| crate::lacking::of_paper(root, what);
    let mut paper = Paper::default();
    if let Some(size) = said("size") {
        paper.read_size(&size);
    }
    if let Some(all) = said("margin") {
        let all: Option<Vec<_>> = all.split_ascii_whitespace().map(margin).collect();
        let at = |i| all.as_ref().and_then(|a| a.get::<usize>(i)).copied();
        let top = at(0);
        let right = at(1).or(top);
        paper.margins = [top, right, at(2).or(top), at(3).or(right)];
    }
    for (side, name) in paper.margins.iter_mut().zip(SIDES) {
        *side = said(name).and_then(|m| margin(&m)).or(*side);
    }
    paper
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{QuirksMode, StyleEngine};

    fn paper(css: &str) -> Paper {
        let mut e = StyleEngine::new(800.0, 600.0, QuirksMode::NoQuirks);
        e.add_author_stylesheet(css, "https://site.test/");
        let mut dom = px_dom::parse("<!DOCTYPE html><p>x");
        let root = e.style_document(&mut dom.arena).expect("style");
        super::paper(&dom.arena, &root)
    }

    fn px(v: i32) -> Au {
        Au::from_px(v)
    }

    #[test]
    fn what_a_page_says_of_its_paper() {
        assert_eq!(paper("p { margin: 0 }"), Paper::default());
        let p = paper("@page { size: 4in 6in; margin: 0 .25in 10% }");
        assert_eq!(p.size, Some((px(384), px(576))));
        let (long, part) = (Margin::Long, Margin::Part(1000));
        let sides = [long(Au(0)), long(px(24)), part, long(px(24))];
        assert_eq!(p.margins, sides.map(Some));
        let p = paper("@page { size: letter }");
        assert_eq!(p.size, Some((px(816), px(1056))));
        let p = paper("@page { size: Letter landscape }");
        assert_eq!((p.size, p.lies), (Some((px(1056), px(816))), Some(true)));
        let p = paper("@page { size: landscape }");
        assert_eq!((p.size, p.lies), (None, Some(true)));
        assert_eq!(paper("@page { size: 5in }").size, Some((px(480), px(480))));
    }

    #[test]
    fn what_cannot_be_read_says_nothing() {
        for css in [
            "@page { size: 5in huge }",
            "@page { size: -5in 3in }",
            "@page { size: a4 5in }",
            "@page :first { size: 5in }",
            "@page label { size: 5in }",
            "@media (width > 9000px) { @page { size: 5in } }",
            "p { size: 5in }",
        ] {
            assert_eq!(paper(css), Paper::default(), "{css}");
        }
    }

    #[test]
    fn the_last_rule_counts_unless_one_is_important() {
        let p = paper("@page { size: 5in } @page { size: 6in }");
        assert_eq!(p.size, Some((px(576), px(576))));
        let p = paper("@page { size: 5in !important } @page { size: 6in }");
        assert_eq!(p.size, Some((px(480), px(480))));
    }
}
