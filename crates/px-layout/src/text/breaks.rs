//! Where a line of several styles may end (CSS Text 3, section 5.1).
//!
//! The part that may not wrap in a text that does, like a price in a sentence, and the other
//! way round. Which style decides goes by the place: a space belongs to the element it is in,
//! and between two other characters it is the innermost element that both are in.

use px_text::linebreak::{self, Kind, Opportunity, Options, WhiteSpace, glues};

use super::{Asked, OBJECT};

/// The places where a line may end, in order.
pub(super) fn of(asked: &Asked<'_>) -> Vec<Opportunity> {
    let mut all = of_text(asked);
    let had = all.len();
    let places = asked.edges.iter().filter(|e| e.open && e.gives);
    for e in places.filter(|e| wraps(e.breaking.white_space)) {
        if e.offset > 0 && e.offset < asked.text.len() {
            all.push(Opportunity {
                offset: e.offset,
                kind: Kind::Soft,
                hyphen: false,
            });
        }
    }
    if all.len() > had {
        // The strongest of each place goes first, and stays.
        all.sort_by_key(|o| (o.offset, std::cmp::Reverse(o.kind)));
        all.dedup_by_key(|o| o.offset);
    }
    all
}

fn wraps(space: WhiteSpace) -> bool {
    !matches!(space, WhiteSpace::Nowrap | WhiteSpace::Pre)
}

/// Those that the text itself has.
fn of_text(asked: &Asked<'_>) -> Vec<Opportunity> {
    let own = asked.style.breaking;
    if asked.ranges.iter().all(|r| r.style.breaking == own) {
        return in_one(asked, &own);
    }
    let mut all: Vec<(Options, Vec<Opportunity>)> = Vec::new();
    let mut out = Vec::new();
    for style in std::iter::once(own).chain(asked.ranges.iter().map(|r| r.style.breaking)) {
        if !all.iter().any(|(s, _)| *s == style) {
            all.push((style, in_one(asked, &style)));
        }
    }
    let mut decides = Decides::new(asked);
    // Each list is in order, so the next of all is the least of the heads.
    let mut heads = vec![0usize; all.len()];
    loop {
        let next = |(head, (_, list)): (&usize, &(Options, Vec<Opportunity>))| {
            list.get(*head).map(|o: &Opportunity| o.offset)
        };
        let Some(at) = heads.iter().zip(&all).filter_map(next).min() else {
            return out;
        };
        let style = decides.at(at);
        for (head, (of, list)) in heads.iter_mut().zip(&all) {
            let Some(o) = list.get(*head).filter(|o| o.offset == at) else {
                continue;
            };
            *head += 1;
            if *of == style {
                out.push(*o);
            }
        }
    }
}

/// Whether the character at a place is not of the page: it stands in an empty box.
fn holds_box(asked: &Asked<'_>, at: usize, c: char) -> bool {
    let first = asked.edges.partition_point(|e| e.offset < at);
    let mut here = asked.edges.iter().skip(first);
    c == crate::inline::HOLDS && here.any(|e| e.open && e.offset == at)
}

/// Those that there would be if all of it had this style.
fn in_one(asked: &Asked<'_>, style: &Options) -> Vec<Opportunity> {
    let text = asked.text;
    let mut all = linebreak::opportunities(text, style);
    // What holds an empty box glues, and that box may begin a line all the same.
    let holds = |(at, _): (usize, &str)| {
        let before = text.get(..at)?.chars().next_back()?;
        (before == ' ').then_some(at)
    };
    let held: Vec<usize> = text
        .match_indices(crate::inline::HOLDS)
        .filter_map(holds)
        .collect();
    if asked.atomics.is_empty() && held.is_empty() || !wraps(style.white_space) {
        return all;
    }
    // CSS Text 3, section 5.1: a line may end on both sides of an atomic inline, whatever
    // UAX #14 says of U+FFFC, but not next to what glues.
    let glued =
        |at: usize, c: Option<char>| c.is_some_and(|c| glues(c) && !holds_box(asked, at, c));
    let atomics = asked.atomics.iter().flat_map(|a| {
        let (at, end) = (a.offset, a.offset + OBJECT.len_utf8());
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text.get(end..).and_then(|t| t.chars().next());
        let from = at - before.map_or(0, char::len_utf8);
        let before = (!glued(from, before)).then_some(at);
        [before, (!glued(end, after)).then_some(end)]
    });
    let atomics = atomics.flatten();
    for offset in atomics.chain(held) {
        if offset > 0 && offset < text.len() {
            all.push(Opportunity {
                offset,
                kind: Kind::Soft,
                hyphen: false,
            });
        }
    }
    // Stable, so an existing (possibly stronger) entry wins the dedup.
    all.sort_by_key(|o| o.offset);
    all.dedup_by_key(|o| o.offset);
    all
}

/// Whose style decides at a place. It is asked for one after the other.
struct Decides<'a> {
    asked: &'a Asked<'a>,
    range: usize,
    edge: usize,
    /// The elements that are open there.
    open: Vec<Options>,
}

impl<'a> Decides<'a> {
    fn new(asked: &'a Asked<'a>) -> Decides<'a> {
        Decides {
            asked,
            range: 0,
            edge: 0,
            open: Vec::new(),
        }
    }

    fn at(&mut self, offset: usize) -> Options {
        let Asked {
            text,
            ranges,
            edges,
            ..
        } = *self.asked;
        // The range of the character before.
        while ranges.get(self.range).is_some_and(|r| r.end < offset) {
            self.range += 1;
        }
        let own = self.asked.style.breaking;
        let range = ranges.get(self.range);
        let before = range.map_or(own, |r| r.style.breaking);
        let last = text.get(..offset).and_then(|t| t.chars().next_back());
        if range.is_none_or(|r| offset < r.end) || last.is_none_or(char::is_whitespace) {
            return before;
        }
        // The innermost of those that neither end nor begin here.
        let mut around = None;
        while let Some(e) = edges.get(self.edge).filter(|e| e.offset <= offset) {
            if e.offset == offset {
                around.get_or_insert(self.open.len());
            }
            if e.open {
                self.open.push(e.breaking);
            } else {
                self.open.pop();
            }
            around = around.map(|n: usize| n.min(self.open.len()));
            self.edge += 1;
        }
        let n = around.unwrap_or(self.open.len());
        n.checked_sub(1)
            .and_then(|i| self.open.get(i))
            .copied()
            .unwrap_or(own)
    }
}
