# 112 — A new tab, and a window that keeps nothing

- **Status:** accepted by the implementer; it follows ADR 033, 054, 055 and 111
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 3 (the UI does not move): the menu gets one row, and
  nothing else of the window changes. 5: the page of a new tab stays silent. 11: what the window
  keeps is said where it is opened, and so is what that does not cover.
- **Dependencies:** none

## Context

A new tab showed a page made for the first pictures of the engine, with `about:welcome` in the
address bar, and whoever wanted to go somewhere had to press the address bar first. The page
that was drawn for a new tab (`px_pages`) was in the repository and in no window.

The switches for cookies, history and tabs (ADR 054, 056, 111) are for all windows. Whoever has
one on, and is about to look for a present or at somebody else's mail, had to know that the
browser takes `--private` on the command line.

## Decision

**A tab with nothing in it shows that page, and an address can be typed at once,** also when the
reader comes back to such a tab, and after a press on the page, which draws a field and has no
other. The address bar is empty then and says "Enter an address". An address that was half typed
is forgotten when another tab is looked at: it was not for that one.

**Our own pages have the colours of the window.** Sites are still told that it is a light one,
which says nothing of the reader. A switch in Settings, "Light window", turns both from dark to
light at once; until now that was an option on the command line. The switch says that sites are
not told.

**"New private window" in the menu, and Ctrl+Shift+N,** start the browser once more with
`--private`. It has no profile, so there is nothing that it could write a history or cookies to,
and nothing that a switch could turn on. It shares no process with the window that it was opened
from. Its new tab says what it keeps, that files that are saved stay, and that sites and whoever
runs the network still see it.

## Alternatives rejected

**A private tab in the same window.** One wrong tab in a window of twenty is how something ends
up in a history. And two kinds of state in one process are one mistake away from each other.

**A window of another colour,** as others have. The page of its new tab says it in words, and
Settings, the bookmarks and the history say it again.

**"New window" as well.** Two windows with one profile need one process for both, which this is
not yet.

## Consequences

`about:welcome` and the two pages with it are for the tests now and are not in what is built for
readers. `about:privacy` and `about:version` are still not reachable: they speak of an update
check that is not there yet.

## Verification

`crates/px-shell/tests/places.rs`: `a_new_tab_waits_for_an_address`. `crates/px-pages/src/lib.rs`:
`a_page_is_as_the_window_is`. `crates/px-shell/tests/settings.rs`: `the_window_is_light_or_dark`. `crates/px-broker/src/another.rs`: `this_program_is_started`.
