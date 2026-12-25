# 120 — A menu on each tab

- **Status:** accepted by the implementer; it follows ADR 086 and 090
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** 3 (the UI does not move): nothing that was there moves. The second
  button does something on a tab, where it did nothing.
- **Dependencies:** none

## Context

Of what is done with tabs only going to one, moving one and closing one could be done. Whoever
has twenty open and wants one of them closed nineteen.

## Decision

**The second button on a tab** opens a menu for that tab, whichever is in front: Reload,
Duplicate, Close tab, Close the other tabs, Close the tabs after it, Reopen closed tab. It is the
menu that pages have (ADR 086). With the keyboard it is Enter or Down on the tab in front, when
the focus of the window is on it. The shortcuts are shown only in the menu of the tab in front,
as they are about no other.

**A duplicate** stands beside its tab and has the same places before and after it, but for those
that are the answer to a form. Its page loads anew.

**Closing several** closes at once those whose pages have nothing of the reader's to lose. Of the
others the first asks (ADR 090), and the rest stay. All that go can be had back one by one.

## Alternatives rejected

- **Ask whether nineteen tabs are really to be closed.** They come back with one key each.
- **Mute, pin, groups.** There is no sound, and the others are a way to keep tabs that bookmarks
  and "the same tabs next time" (ADR 111) are there for.

## Consequences

What a page keeps for its tab alone (`sessionStorage`) is not in the duplicate, as it is
elsewhere.

## Verification

`crates/px-ui/src/chrome.rs` (the menu by pointer and keyboard), `crates/px-shell/src/shell.rs`
(each line of it), `crates/px-shell/tests/scripts.rs` (a tab that minds), and
`chrome-light-tab-menu` in `crates/px-ui/tests/baselines`.
