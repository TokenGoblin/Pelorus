# ADR 083: What a page says to the reader

- Status: accepted
- Date: 2026-12-24
- Phase: 13 (what sites need)
- Invariants touched: 11 (nothing that tricks, ADR 055), which it keeps. A page's process
  still draws only in its own area
- Dependencies: none new

## Context

`alert`, `confirm` and `prompt` showed nothing, and `confirm` came back with a no. Older
shops ask "Remove this from your cart?" that way, and there the button did nothing at all.
They are also what pages have used to hold readers: a box over the whole browser that says
your computer is infected, and comes back.

## Decision

1. **The page waits and the window does not.** The process says what it has to say
   (`FromPage::Asks`) and waits for `ToPage::Answers`, which goes past everything else that
   waits for it. The watchdog does not count that time. Every other tab goes on, and so do
   the tabs, the address field and Back.
2. **The window says who asks.** The panel names the site from the address that the window
   knows, in the color of addresses, and the page's words stand under it in a box of their
   own: 12 lines of them at most, without what turns text around or cannot be seen. The
   buttons say "Cancel" and "OK" whatever the page would like them to say, and look alike.
3. **What was on its way is no answer.** For half a second neither a press nor a key counts.
   Enter is a no to a question until the reader has gone to "OK". Escape is a no.
4. **From the second time on it can be told to stop.** The page then has a no at once,
   each time, until it is loaded again.
5. **Only the site that the reader sees at the top.** A page in a frame of another origin
   has a no, as in other browsers, and one in a `sandbox` without `allow-modals`.
6. **Every question is answered.** Going elsewhere, loading again and closing the tab are a
   no, and one of a page that the window does not know any more is a no at once: the other
   pages of the process wait with it.
7. **A page in a tab that is not in front waits** until the reader comes to it. In a tab that
   a program opened or drives (ADR 078) nobody would, so there it is a no.

A page that asks on its way in is put in place first, so that what is behind the panel is
never another site's page.

## Alternatives rejected

**A window of the system's.** It holds up the browser, and it looks as if the computer spoke.

**Going on showing nothing.** The standard allows it. It breaks a cart, and nobody can tell
why.

**Taking the keyboard only when it is given.** So does the question about a program, which
comes by itself. Here nothing else can be typed in, and a `prompt` has to be typed in at once.

## Consequences

A page can still take the reader's attention for as long as its tab is in front. It cannot
take the browser, or say that it is somebody else.

## Verification

`crates/px-ui/src/saying.rs`, `crates/px-script/tests/platform.rs`
(`a_page_says_something_...`), and with real processes `crates/px-content/tests/pages.rs`
(`sandbox_pages_one_waits_for_the_reader_...`, `..._that_asks_on_its_way_in_...`) and
`tests/framed.rs` (`sandbox_framed_only_the_site_that_shows_...`). The page `asks` of
`px-hostile` asks 500 times without waiting. Both messages have seeds in `page_vocab`.
