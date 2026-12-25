# ADR 103: Pages that are in each other know which of them has the keyboard

**Status:** accepted
**Date:** 2026-12-25
**Phase:** daily driver, steps 7 and 14
**Invariants touched:** 1 (no ambient authority), 5 (silence by default), 9 (authority from the channel)
**Dependencies:** none

## Context

A checkout keeps the fields for a card in a page of another site, in a frame. Tab went round in the
page that was pressed last: whoever filled in an address with the keyboard could not get to the
card. And the page around was told nothing when the reader pressed something in the frame. Its own
field kept the ring, and forms that check a field when it is left did not check it.

Each page is in a process of its own (ADR 065), and neither knows what the other has in it.

## Decision

- The window knows which page has the keyboard, and tells each page of the tab when that changes
  for it (`ToPage::Keys`): it is in the page, in what is in this frame, or elsewhere. From that a
  page has `document.activeElement` (the frame), `document.hasFocus()`, and the `blur` and `focus`
  of its elements and its window.
- **Whether the window itself has the keyboard is not told.** `hasFocus()` of a page that has it
  among its own stays true when the reader looks at another program. Sites use that to see who is
  watching, and nothing needs it.
- A frame is a stop for Tab, where its place in the page is. The page says that Tab leads into it
  (`FromPage::Tabbed`), and the window tells the page in the frame to go to its first thing, or
  backwards to its last. A page in a frame says so where nothing comes after, and the one around
  goes on from the frame. One with nothing to stop at leads out at once.
- The window takes that only from the page that has the keyboard, after the reader pressed Tab and
  before they do anything else, and no more often than there are pages to go through. So a page
  cannot take the keyboard, or give it away, by itself.

## Alternatives rejected

- *The window asks every page for its stops and goes through them itself.* It would know more of
  pages than it has to, and would have to be told of every change.
- *Tell of the window too, as other browsers do.* See above.

## Consequences

- A page can tell that the reader is in one of its frames, as in every browser. It is not told what
  they do there.
- Tab from the last thing in the page at the top goes to nothing and then to the first one, as
  before. It does not go to the buttons of the window.

## Verification

`crates/px-shell/tests/frames.rs`, `tab_goes_into_a_frame_and_out_of_it`: the places in both pages
after each press, what each is told, and that a page which says it unasked is not heard.
