# 111 — The tabs of the last time

- **Status:** accepted by the implementer; it follows ADR 054, 055 and 056
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 5 (silence): a tab that comes back asks nobody for
  anything until it is looked at. 11: it starts on its private side, and says what it costs.
- **Dependencies:** none

## Context

What was open was gone with the window, also when the computer had only been restarted for an
update. Whoever has ten tabs open for a trip or a purchase cannot use a browser like that. But a
list of what somebody had open is as private as their history, and many share a computer.

## Decision

**A switch, "Open the same tabs next time", that is off.** It stands under the one for the history
and is worded as that is: what it gives, that it is a file that is not encrypted yet, who can read
it, and that turning it off deletes the file. It does so at once.

**Kept are the addresses and the names of the tabs,** in their order, and which was in front, at
most ten seconds after something changed and when the window closes. So they are there after a
crash too. Not kept are tabs that programs opened (ADR 078), our own pages, what was typed in a
page, and what a form sent: the address of its answer is asked for like any other.

**A tab that comes back is a name until it is looked at.** Only the one in front loads. With fifty
tabs that is one page to wait for and not fifty, and forty-nine sites are not told that their
reader has just sat down.

Started with an address, the browser has that in front and the others before it.

## Alternatives rejected

**Asking at the start whether to open them.** A question at every start is one that nobody reads.

**Keeping where each tab had been before.** It is history, which has a switch of its own.

**On by default,** as some browsers have it after a crash. Then there is a file of what was open on
every computer, whether its owner knows it or not.

## Consequences

`--private` keeps and brings back nothing. The file is written by the window that has the profile.

## Verification

`crates/px-shell/tests/places.rs`: `the_tabs_of_the_last_time_come_back_when_that_is_turned_on`,
with what is asked of the site. `crates/px-store/tests/profile.rs`: `tabs_are_kept_only_when_asked`.
