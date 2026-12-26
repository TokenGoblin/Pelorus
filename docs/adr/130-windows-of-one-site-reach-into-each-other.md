# 130 — Windows of one site reach into each other

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 14 (frames and windows)
- **Invariants touched:** 2 (state by top-level site), 9 (authority from the channel). Neither changes.
- **Dependencies:** none new

## Context

`window.open('')` gives a page a window with nothing in it (ADR 087). Shops and the companies
that take payments for them write "please wait" into it and send it on once they know where to.
Bills to be printed are written into one as well. Here such a window was one of nobody's: whoever
reached into it got a `SecurityError` in the middle of paying, and what came after that line never
ran.

"Sign in with" has the same need at its end. The other site sends the reader back to a page of
the shop's own, in the window that the shop opened, and that page calls a function of the shop's
(`opener.signedIn(…)`), or the shop has looked every moment at where the window is
(`w.location`) until it could read it.

By the standard the empty document of a window has the origin of whoever opened it, and the two
do with each other what they like. For the empty page of a frame that is so since ADR 093.

## Decision

1. **The page process makes the empty page when the window is opened,** as it does for an empty
   frame, so that the next line of the script finds it. It is as free as the page that made it:
   its policy, its base address and its cookies are that page's.
2. **The window decides whether it is shown.** It opens a tab only for a press of the reader's
   (ADR 087). When it has, it says to the process that the page it opens next is that one
   (`ToPage::Near`). What a page process says about this opens nothing and joins nothing: it is
   the window that knows who asked, and it puts the empty page into the process of whoever did.
3. **It keeps things where its page does.** That is by the site at the top of the tab of the
   page that opened it, also when that page is in a frame. So an advertisement's frame that opens
   an empty window gets no other store by it than it has.
4. **It ends when something comes into the window.** That is a page of its own, in a process of
   its own, and the two have messages from there on (ADR 087). Scripts hold a window and not the
   page in it, so they find what is there now.
5. **A page of the same origin that comes into the window goes to the process of the one that
   opened it,** and the two do with each other what they like. The window decides, by what it
   knows of both and not by what they say: one origin that is somebody's, one place for what they
   keep, and neither of them asked to be apart (`Cross-Origin-Opener-Policy`).
6. **Where a window is, is told only to who may reach into it.** For everybody else reading any
   part of `w.location` is a `SecurityError`, as it was.
7. Such a page is not put aside for going back. It would still be what the other finds there.

## Alternatives rejected

**A document that only looks like one,** whose text is sent to the window when the script is
through. Scripts and handlers written into it would be of nobody, and what the reader does in it
would not be heard by the page that waits for it.

**An empty page in a process of its own that is told what to show.** The script goes on in the
next line, and reads what it has written.

## Consequences

- Two tabs can have one process now. It stays as long as either is open, and if one page in it
  hangs so does the other, as with frames.
- Going back to an empty page is going back to nothing: what was written is not kept.
- A page that is in a frame of another site and opens one of its own reaches only what is empty:
  the two keep things in different places (invariant 2), and so are in different processes.
- `w.opener === window` is false when asked from the outside about a page that is there: what one
  page holds of another's window is an object of its own.

## Verification

- `crates/px-shell/tests/frames.rs`: `a_page_fills_the_window_that_it_has_opened_and_sends_it_on` and
  `a_page_of_the_same_site_in_an_opened_window_is_reached_and_reaches_back`.
- `crates/px-content/tests/framed.rs`:
  `sandbox_framed_an_opened_window_is_its_pages_until_it_goes_elsewhere`, with the processes there
  are before and after.
- The seed `near` in `page_vocab`.

This is wrong if a page gets into the document of a window that it did not open, or of one that
has gone to another site, or if an empty window can be shown without a press.
