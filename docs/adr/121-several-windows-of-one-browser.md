# 121 — Several windows of one browser

- **Status:** accepted by the implementer; it follows ADR 054, 078, 110, 111 and 112
- **Date:** 2026-12-25
- **Phase:** daily driver, step 20 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 2 (what is kept is kept by site): two windows have the same
  for the same site, as two tabs have. 3 (the window does not move): the menu has one entry more,
  and so has the one of a link.
- **Dependencies:** none

## Context

There was one window. Who wants a shop on one screen and the reviews on the other, or work and
trip apart, cannot have it, and "New window" is in the menu of every browser. Two programs cannot
have one profile, so it takes one process for both.

## Decision

**"New window" is in the menu, with Ctrl+N,** and so is "Open link in new window" for a link, which
Shift with a click does too. The browser started again without an address opens one as well, where it
opened a tab before. A new window has a new tab and is as large as the one it came from.

**Each window is a `Shell` on a thread of its own,** with its own connection to the display, its own
tabs and its own processes for the pages. Nothing in the display layer or in the loop knows of more
than one window, and one that is busy or fails does not hold the others up.

**What there is once is in `shell/shared.rs`:** the network and the profile, the bookmarks and the
history, how large sites are shown, and what sites keep by script. Signing in in one window is
signing in in all. Pages of a site hear of each other across windows as they do across tabs:
storage, channels, databases and locks.

**What sites keep has one lock.** Who has it first hears what the other windows did, then does its
own and tells them. So all pages hear of everything in the same order, which is what keeps their
copies the same. A page of a window that is closed gives its locks back, however the window went.

**One window does what is done once:** it listens for what other programs open (ADR 110) and has the
door for those that may use the browser (ADR 078). When it is closed another takes over. What is
opened comes in the window that was in front last. Programs see the tabs of the window that has the
door and of no other, and a link in a tab of theirs does not open a window.

**Closing a window closes its tabs.** With "Open the same tabs next time" (ADR 111) the file has the
tabs of each window, and each comes back in a window. That of the last one that is closed is there
the next time, and all of them are after a crash.

**A private window is still a browser of its own** (ADR 112). A link of its opens another window of
the same, and "New window" one of the browser that the reader has.

## Alternatives rejected

**One `Shell` with many windows.** Every field would be by window, and one thread would draw for all.

**A process for each window and one for what they share.** It is the better wall, and a browser of
its own size. The pages are in processes of their own either way.

**Moving a tab to another window by dragging it.** The page would have to change hands between two
windows, or load again and lose what was typed. It is in the backlog.

## Consequences

- "Until you close this window" was true of one window. Those lines say "the last window" now.
- Who closes two windows one after the other finds the tabs of the last one the next time. There is
  no "Quit" that closes both.
- Files that are saved are listed in the window that they were pressed in.

## Verification

`crates/px-shell/tests/beside.rs`: what two windows have together and hear of each other, a lock that
outlives its window, a link with its referrer, the settings, the tabs of both, and what other
programs open. `crates/px-shell/tests/window.rs`, on Windows: Ctrl+N, and the browser goes on when the
first window is closed.
