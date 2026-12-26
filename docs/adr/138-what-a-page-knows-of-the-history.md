# 138 — What a page knows of the history of its tab

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 14 (windows and frames), 19 (privacy)
- **Invariants touched:** none
- **Dependencies:** none new

## Context

Pages have a way back of their own: "Continue shopping", the arrow in a checkout.

```js
if (history.length > 1) history.back(); else location = '/';
```

`history.length` was one for every page that came, and counted what the page made from there on. So
such a button always led to the front page, and never to the list that the reader had come from.

By the standard it is the number of all the places in the tab. That says how much the reader has
looked at before they came, also elsewhere, and together with other things it is one more way to
know them again.

## Decision

1. **A page is told of every place of its own origin in the tab.** It could have counted those.
2. **Of the others it is told only that there are some:** however many come one after another, they
   count as one. Pages of ours, like the one that a new tab begins with, do not count at all.
3. **The window process counts** (`ToPage::Places`), when a page is opened, when it goes on within
   itself, and when the reader comes back to it. What a page adds in between it counts itself.
4. What `history.back()` and `history.go(n)` do does not change: they go by the places there are.

## Alternatives rejected

**The number of the standard,** for what it says of the reader.

**One or two, whatever there is.** Pages that show one list after another compare the number with
the one that they began with, to know how many of their own there are.

## Consequences

- `history.go(-(history.length - 1))`, to the very beginning, goes less far than it would elsewhere.
- A page can tell that the reader was somewhere else before in this tab. The `Referer` of a link says
  more than that.

## Verification

- `crates/px-shell/tests/frames.rs`: `a_page_knows_whether_there_is_a_way_back_and_not_how_long_it_is`.
- `crates/px-shell/tests/privacy.rs` has the number that a first page finds: one.
- The seed `places` in `page_vocab`.

This is wrong if a page can find out by this number how many pages of another site were looked at.
