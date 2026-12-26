# ADR 090: Before the reader leaves a page

> **Note, 2026-12-25:** closing the window asks once more when files are not saved yet: they are
> arriving, or wait for the reader to say that they want them (`Shell::may_lose_files`). The panel
> names the first and counts the rest, and points 3 and 5 hold for it too.

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 13 (what sites need) and daily driver, step 15
- Invariants touched: 11 (nothing that tricks, ADR 055), which it keeps
- Dependencies: none new

## Context

A page can ask to have its reader asked before they leave it (`beforeunload`): the answer to a
mail is half written, a payment is on its way. We did not ask, and a closed tab took it all.
Pages have also used this to hold readers, with words of their own ("Wait! You have won"), until
browsers stopped showing the words, and then stopped asking when nobody had touched the page.

## Decision

1. **The page says yes or no, and nothing else.** The window tells it that the reader is about
   to go (`ToPage::Leaves`), and it says whether it minds (`FromPage::Stays`). The panel is that
   of ADR 083 with the window's words: whose page it is, that the page wants them asked, and two
   buttons that look alike, "Stay" and "Leave".
2. **Only where there can be something to lose.** The window asks the page only when it has said
   that it listens for this, and when the reader has pressed or typed something in it since they
   were last asked. The window knows that by itself.
3. **Nobody is held.** A page that does not answer within a second does not mind. Doing the same
   again while the question is there is a yes, once it has been there for half a second. After a
   yes a page is not asked again until the reader does something in it.
4. **A page does nothing else meanwhile.** Where it sends the reader, and what it says to them
   with `alert`, does not count from when they are about to leave until they have answered.
5. **It is asked wherever the page would go:** another address, back and forward, loading again,
   closing the tab, and closing the window, one tab after the other, each in front when it is
   asked about. Where a program drives the tab (ADR 078) nobody would answer, so it is not asked.

## Alternatives rejected

**Not asking when Back would bring the page back as it was.** Often it would (up to five pages
of a tab are kept). The reader cannot know when it does not.

**The page's words.** See above.

**Waiting for a page for as long as it takes.** A page could then keep a tab from closing.

## Consequences

Leaving such a page takes one journey to its process and back, a few milliseconds. A page that
wants to can cost a reader who has pressed something in it one more press each time.

## Verification

`crates/px-shell/tests/scripts.rs` (`the_reader_is_asked_before_...`) leaves a page in each of
these ways, with one that tries to go somewhere else and to speak while it is asked. In
`crates/px-content/tests/pages.rs` a hostile process says that it minds before anybody asked,
and does not answer when asked. The three messages have seeds in `page_vocab`. This is wrong if
a page can ever keep a tab open, or put its own words in that panel.
