# 072 — What stays of the last layout of a page

- **Status:** accepted by the implementer
- **Date:** 2026-12-23
- **Phase:** daily driver, step 13
- **Invariants touched:** none changes. The box tree is the same on repeat runs; this adds that
  it is the same with a past as without one.
- **Dependencies:** none

## Context

A script that changes something on a page and then asks where a box is has the page styled and
laid out again, from nothing. Shops do that all the time: a menu that measures itself, a slider,
a list that loads more as it is scrolled. On a page with 400 products (4,800 elements, a common
style sheet) one change and one question took 147 ms, and with 48 products 18 ms.

## Decision

**The document stays a value; what is worked out from it is copied where it must come out the
same.** Every pass still makes a whole new table of styles and a whole new tree of fragments.
Nothing is changed in place, so nothing can be left over from before that nobody looked at.

**Styles** (`px_css::restyle`). An element starts with the style that it had. Which have to be
asked about again is stylo's own work, from what an element was before (`Snapshot`), and from
what the rules asked about the children of an element for those whose neighbors changed. A page
whose rules use `:has()` is styled from nothing, as are one with shadow trees and one with
container queries.

**Layout** (`px_layout::block::graft`). What is in a box follows from what is in the document
there and from what the box was entered with: its width, the height that percentages are of,
and a few more (`Entry`). Where both are what they were, its fragments are copied. Positioning,
transforms and scrolling are done to the finished tree, to all of it as ever. A box in which
something waits for the height of a box outside it is laid out again.

**What is drawn is made when somebody looks.** The scene, the links, the places that Tab stops
at and the text for finding and copying are not made for a script that only measures.

**It is checked against doing it from nothing.** With the feature `checked`, which every test
with `--all-features` has on and nothing that is run by a person has, each style and each
fragment that came of the last time is compared with one from nothing, and the page breaks where
they differ. `crates/px-shell/tests/again.rs` changes pages at random that way: classes, styles,
texts, elements put in, taken out and moved, tables, flex boxes, grids and floats.

## Alternatives rejected

- **Marking what is dirty and changing the tree in place.** It is what the large engines do and
  the fastest there is. It is also where their hardest mistakes come from: a mark that was
  forgotten shows up as a box in the wrong place on somebody's page, much later. Here the worst
  is that something is worked out again that need not be.
- **Going by the element's own height only (a relayout boundary).** Few boxes of a real page
  have a height of their own.

## Consequences

- The same change and question take 40 ms with 400 products and 4 ms with 48. What is left grows
  with the page, not with the change: comparing the document, copying the tree, and what is done
  to a finished tree.
- A page keeps its last fragments twice: as they were before they were put in their places, and
  after.
- Something new that a box's inside goes by has to be put in `Entry`, and a new thing that layout
  reads from a style in `px_css::changed::differs`. The random pages are there to find the one
  that was forgotten.
- Two mistakes that were there before were found by it: what the rules ask about an element's
  neighbors was noted for the element instead of its parent, and a box in an inline block was
  moved by the offsets of what the inline block is in.

## Verification

`crates/px-shell/tests/again.rs`; every other test that lays a page out more than once, with
`checked` on.
