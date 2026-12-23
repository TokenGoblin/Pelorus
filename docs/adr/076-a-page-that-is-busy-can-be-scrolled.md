# ADR 076: A page that is busy can be scrolled

- Status: accepted
- Date: 2026-12-23
- Phase: 13 (speed), with what ADR 040 said of scripts that do not end
- Invariants touched: none. What runs where, and what it may do, is as it was (ADR 057)
- Dependencies: none new

## Context

One thread of a content process does everything about its pages: scripts, style, layout and
painting. A shop's page of products that was tried is shown after about two seconds, and
then its script builds all of it once more in one go. That took ten seconds on the computer
it was tried on. All that time the reader could look at the page and not scroll it. And
after ten seconds the watchdog (ADR 040, layer 2) took it for a script that does not end:
the process went, and with it a page that worked.

Other browsers scroll such a page. Theirs have a thread that puts together what was painted
before.

## Decision

1. **What was painted last can be drawn further down by another thread.** A page's picture is
   a list of what is drawn and how far each thing moves (`px_paint::scene`), and scrolling
   never lays anything out. The thread that has the pages shares that list whenever it
   paints (`px_page::Ahead`). A third thread draws it when a turn of the wheel has waited for
   40 ms. Headers that stay, boxes that scroll and scrollbars are where they would be,
   because it is the same code that finds where they are.
2. **It changes nothing about the page.** Scripts are told of the wheel when they are done, in
   its turn, and `scrollY` is not another number in the middle of one. Then the page goes
   where it was shown.
3. **The window says of a wheel twice when it is kept waiting**: at once (`ToPage::Ahead`), and
   in its turn with what came meanwhile. It waits for a page before it says more to it, so
   what is said in turn would come too late.
4. **A page that may want the wheel for itself is asked first**, as a map does: one with a
   listener for it that is not passive. One on the whole page is passive unless it says
   otherwise, which is the standard (DOM, "default passive value") and was not so here.
5. **The watchdog waits for a minute**, not ten seconds. A slower computer than that one may
   need several times as long for the same page, and the reader can use it meanwhile, or
   close it. A loop that does nothing else is still ended by the engine's own limit, which
   counts and does not wait. A worker has two minutes, as before.

What is not done: the keyboard and dragging a scrollbar wait for the page. So does what a
page with a frame in sight, an open menu or a message about a form shows, and a page that is
in a frame itself. They are drawn with something that only the page's own thread has.

## Alternatives rejected

- *A way to interrupt the engine.* The page could then answer between two instructions of a
  script. That is a feature, and our copy of the engine gets none (ADR 070). It would also
  not help during layout, or in the middle of one long search through text.
- *The page paints more than is in sight, and the window moves it.* What stays in place would
  move along, and a box that scrolls would not.
- *Asking the reader whether to wait*, as others do. A question that most cannot answer; the
  page is there, it can be scrolled and it can be closed.

## Consequences

- What was painted last is kept as long as the page is: its list of what is drawn, which the
  page had anyway, and a copy of what is in its form controls.
- A canvas that is drawn on while a script runs is not shown moved until it is painted.
- A click on a page that is busy waits, as it does everywhere.
- A page that took long to see to a press gives the window a moment to say that the press is
  over before its timers go on. A button that counts for as long as it is held would
  otherwise count on, though the reader had let go of it.

## Verification

- `crates/px-page/tests/ahead.rs`: shown ahead is what the page shows by itself, no jump
  back when it has done some of it, boxes that scroll, listeners, pages that are gone, a
  press that is over before a page has seen to it.
- `crates/px-script`: which listeners are passive.
- By hand: the page of products of the shop above in the real window, and a page that does
  nothing for six seconds.
