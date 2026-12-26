# 131 — Frames of one site find each other in the page of another

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 14 (frames and windows)
- **Invariants touched:** 9 (authority from the channel). It does not change.
- **Dependencies:** none new

## Context

The fields for a card in a shop's page are frames of the company that takes the payment, one for
the number, one for the date and one for the code, so that the shop never sees what is typed. The
frames have to find each other: the button that pays is in one, and what it sends in the others.
They do it by way of the page that they are all in (`parent.frames[0]`, `parent.frames.length`,
`parent.frames.number`). Here that page had no frames for them (ADR 065), and the payment waited
for an answer that never came.

By the standard anybody in a page is told how many frames it has and gets the window of each. How
many there are says something of what the reader sees there, and has been used to find out whether
they are signed in, or what a search of theirs had found.

## Decision

1. **A page in a frame is told of those frames around it that have a page of its own origin,** and
   of no others. `length` is how many of these there are, and numbers and names lead to these only.
2. **The window tells it** (`ToPage::Beside`), as it knows of each page what it is of and what it
   is in. They are in one process already (ADR 065), so they reach into each other as pages of one
   origin do (ADR 093).
3. **It is told again when one comes or goes.** The numbers that it knows them by do not change.
4. **The page on top of a tab of another site has no frames** for whoever opened it or holds it in
   a frame, as before.

## Alternatives rejected

**All frames, as the standard has it.** An advertisement would learn what else is in the page
that it is in.

**Leaving it to the page around them.** Shops do not pass on what is not for them, and the
companies do not want them to.

## Consequences

- `parent.frames.length` is another number here than in other browsers. A page that takes the
  fifth frame of a page of somebody else's by its number gets another one, or none.
- A window that was opened for the payment does not see the frames of the page that opened it.
  The two have messages by way of that page.

## Verification

- `crates/px-shell/tests/frames.rs`: `frames_of_one_site_find_each_other_in_a_page_of_another`,
  with a stranger beside them.
- The seed `beside` in `page_vocab`.
- By hand, with a library that such companies use for this.

This is wrong if a page can tell from it that there is a frame of another origin beside it.
