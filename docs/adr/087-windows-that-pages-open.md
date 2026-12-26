# ADR 087: Windows that pages open

- Status: accepted
- Date: 2026-12-24
- Phase: 13 (what sites need), and daily driver
- Invariants touched: 2 (state by the site at the top) and 11 (nothing that tricks), which it
  keeps
- Dependencies: none new

## Context

A shop that lets the reader sign in, or pay, at another site opens that site in a window of
its own and waits until it says that it is done (`window.open`, `opener`, `postMessage`). Here
such a window opened as a tab, and that was the end of it: the shop was told that there was
no window, and the other site that nobody had opened it. The reader signed in, and nothing
happened.

The same link between two pages is what other things have been done with: advertisements in
windows under the one that is read, and pages that put a copy of the page that opened them in
its place while the reader looks at the other tab.

## Decision

1. **A window opens only when the reader has just pressed something in the page**, one for each
   press, and is a tab beside the page, in front. Whatever size, place or bars the page asks
   for it does not get: the reader sees the tabs and the address, always.
2. **The two may send each other messages**, by the rules that frames have for that: whoever
   sends one can say for which origin it is, and who gets one is told whose it is. The page
   can send the window it opened elsewhere, see whether it is closed, and close it.
3. **A page cannot send the one that opened it elsewhere,** unless they are of one origin.
4. **A page closes only what a page opened,** never a tab of the reader's. When such a tab
   closes, the reader is back at the page that opened it.
5. **Either can want to be apart** (`noopener`, `Cross-Origin-Opener-Policy`). Then they are,
   for good. A link never tells a page who opened it.
6. **Nothing that is kept is shared by it.** The page in the window is at the top of its own
   tab, so what it keeps is that of its own site (invariant 2), as if the reader had gone
   there. An empty window is the page's that opened it, until something comes into it (ADR 130).

Pages have numbers for windows and not more: which tab one is, and whether there is one, is
the window's to know.

## Alternatives rejected

**Going on without.** Signing in with another site's account, and several ways to pay, do
not work without it.

**Asking the reader each time.** They have just pressed "Sign in with". A question that is
always answered with yes is not read when it matters.

**Windows of their own, small, as in other browsers.** The bars are made narrow in those, and
an address that does not fit is what a false sign-in page wants.

## Consequences

- Two sites that both have a script on them can tell each other that this is the same reader,
  when the reader goes from one to the other by a press. They could by the address before.
- What a site does in a window that a tracker opened is not hidden from the reader: it is the
  tab in front.

## Verification

`crates/px-shell/tests/frames.rs` (`a_window_that_a_page_opened_...`,
`pages_that_want_to_be_apart_...`, `a_form_goes_to_the_window_...`,
`a_window_that_a_script_opens_...`), and `px-hostile` for a page that says all of it without
a press.
