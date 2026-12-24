# ADR 085: The whole screen

- Status: accepted
- Date: 2026-12-24
- Phase: 13 (what sites need), and daily driver
- Invariants touched: 11 (nothing that tricks, ADR 055), which it keeps
- Dependencies: none new

## Context

Readers press F11 to have a page on the whole screen, and nothing happened. Pages ask for
the same (`requestFullscreen`), for a photo or a map, and were told no, so their button did
nothing. In other browsers a page then has the whole screen, and what is on it is all its
own: it can draw an address field with any address in it. A line of text that goes away by
itself is what stands between that and the reader.

## Decision

1. **The bars are the reader's.** F11, or "Full screen" in the menu, has the window cover the
   screen and sends the tabs and the toolbar away. Nothing that a page does can do that.
2. **They come back where they were.** With the pointer at the top of the screen, for as long
   as it is on them, and while an address is typed or the menu is open. The page makes way
   and is not laid out anew: it goes on under the end of the screen. F11, the menu and the
   third dot make it a window again.
3. **A page has all there is for the page.** An element for which it asks for the screen fills
   the part of the window that shows the page, over everything else in it. The tabs and the
   address stay, unless the reader has sent them away. It is told what the standard says, and
   Escape takes it back.
4. **Only for a press.** The reader has pressed something in the page just before, and the
   page is not in a frame of another.

On Windows the window is made as large as the screen it is on, and put back where it was. On
Linux the window manager is asked, and does it.

## Alternatives rejected

**The whole screen for pages, with a notice.** Notices go by unread, and pages have drawn over
them. What a reader loses here is the height of two bars, and F11 is one key.

**Going on saying no.** The button of a photo gallery then does nothing.

## Consequences

- A page that measures the screen finds that what it was given is less. Some then leave a
  margin.
- On the whole screen the reader does not see which site it is until they look. They asked for
  that.
- Without a window manager the bars go and the window stays as large as it is.

## Verification

`crates/px-ui/src/chrome.rs` (`on_the_whole_screen_...`), `crates/px-shell/tests/scripts.rs`
(`an_element_has_all_there_is_...`), `crates/px-script/tests/platform.rs`
(`a_page_has_all_there_is_for_it_...`). What Windows makes of it was not seen by anyone yet.
