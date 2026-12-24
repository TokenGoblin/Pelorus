# ADR 097: A page is styled without being laid out when only that is asked

- **Status:** accepted
- **Date:** 2026-12-24
- **Phase:** daily driver, step 14
- **Invariants touched:** none
- **Dependencies:** none added

## Context

A script that changes a page and then asks how something looks gets the answer for the page as it
is now. Until now that was one thing whatever the question was: the page was styled and laid out.
Toolkits ask all the time (is this hidden, what colour is it, what does it say), often after each
change of many. A book on one page, with 100,000 nodes and a script that colours its code, took
over three minutes to open, and nearly all of that went into layouts nobody looked at.

## Decision

1. **What hangs on style alone gets style alone:** `getComputedStyle` but for sizes, `innerText`
  and `checkVisibility`. A length that is written in pixels is answered too. One that is a part
  of something, or `auto`, needs the boxes.
2. **It is a pass like any other.** It begins with how the page was styled last and does over what
  has changed (ADR 072). Transitions begin at it, as they do in other browsers. The last layout
  stays as it is, for what is seen and for the next layout to go by.
3. **It is not done twice.** If nothing has changed until the page is laid out, the layout begins
  with that style.
4. **Not where style hangs on layout:** in a page whose rules have `@container`, and when the
  rules, the fonts or the window are others than at the last layout. Then all of it is done, as
  before.

The passes themselves got cheaper as well. What the attributes of an element say is taken over
with its style. The controls of a page are read for a selector only if that asks about a state.

## Alternatives rejected

- **Mark which parts of the tree have to be laid out again.** That saves more and has to be right
  in every kind of layout. What is there already copies the boxes of what has not changed.
- **Answer from the style as it was where the change seems not to matter.** Whether it matters is
  what the pass finds out.

## Consequences

- A page has up to two styles at once while its script runs.
- The book opens in 31 seconds in place of 195. A question after a change takes 70 ms in place of
  200 in a page of 60,000 nodes. That is still a walk over the page, several times.

## Verification

- `crates/px-page/tests/asked.rs`: answers of both kinds after changes, by turns; lengths; seen
  text; container queries; transitions; shadow trees.
- `crates/px-shell/tests/scripts.rs`: fifty questions do not make fifty layouts.
- With the feature `checked`, every pass is compared with one from nothing.
