# 107 — History by how long ago, and forgetting the last hour

- **Status:** accepted by the implementer; it follows ADR 055 and 056
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** 3 (the UI does not move): two more buttons under the history, after
  the one that was there, and lines between its entries. 11 (ADR 055): forgetting some of it is
  as near as forgetting all.
- **Dependencies:** none

## Context

The history was one long list, and all that could be forgotten was one address or everything.
Whoever looked for a present on a shared computer had to choose between the two. Other browsers
put the days between the entries and ask for a span when they forget.

## Decision

**Lines in the list** say how long ago what is under them was: in the last hour, in the last
24 hours, in the last 7 days, longer ago. The one that counts for the first entry in sight is
always there, however far the list has been turned.

**"Forget last 24 hours" and "Forget last hour"** stand after "Forget all", which stays where
it was. They take out every address that was last visited in that time, write the list at once,
and drop the closed tabs that had been at one of them, as forgetting a single address does.

## Alternatives rejected

**"Today" and "Yesterday".** The browser does not know where the reader's day begins: nothing
in it reads the time zone, and a page is never told it (ADR 066). A day by the clock of
Greenwich would put a visit of the evening under the wrong word. How many hours ago something
was is right everywhere.

**Forgetting only the visits of that hour** and keeping an address that was visited before as
well. The list has one entry for an address, with its last visit alone (ADR 056), so nothing
says when the others were. It is forgotten whole, which is the private one of the two.

**Asking once more before it is done.** What the buttons do is on them, and what is lost can be
found again; "Forget all" does not ask either.

## Consequences

After a clock was set back, an address can stand under an older line than its own. It never
stands under a newer one. Cookies, saved files and bookmarks of that hour stay: the buttons are
in the history and are about that.

## Verification

`crates/px-ui/src/places.rs` has the lines, their place in the panel and the keyboard's way
past them; `crates/px-shell/src/places.rs` has what is under which and what is forgotten, with
a clock that was wrong; `chrome-light-history` in `crates/px-ui/tests/baselines` shows it.
