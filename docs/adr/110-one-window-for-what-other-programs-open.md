# 110 — One window for what other programs open

- **Status:** accepted by the implementer; it follows ADR 054 and 078. With several windows it is
  the one that was in front last, and a start without an address opens another (ADR 121)
- **Date:** 2026-12-25
- **Phase:** daily driver, step 20 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 1 (no ambient authority): there is an end now that programs
  of this user can connect to while the browser runs, and all it takes is addresses to open.
- **Dependencies:** none new

## Context

A link in a mail starts the browser with an address. When it was running already, that was a second
window beside the first, which had the profile: the new one had no bookmarks, no history and none
of the reader's sign-ins, and said so. Nobody can use a browser for every day like that.

## Decision

- The window that has a profile listens at an end of its own (`px_broker::links`): a socket in a
  directory that only this user can enter, or a named pipe whose access list has this user alone.
  It is the kind of end that ADR 078 has, with another name, and one for each profile.
- The browser, started again with the same profile, passes its addresses there and ends. The window
  opens each in a tab, the last in front, and comes to the front. Started with no address it is a
  new tab.
- **Addresses are all that can be said,** at most fifty in 256 KiB, and they are read as what is
  typed in the address bar is. Nothing is answered but that they were taken: who connects learns
  nothing of what is open. Any program that can connect could start the browser with the same
  addresses, so nothing is given that was not there.
- Where nobody answers within three seconds, or there is no place for the end, the start is a window
  as before. `--private` neither passes on nor listens.
- The window waits without looking up again and again: the thread that listens sleeps until
  somebody connects, and wakes the window (`X11Window::waker`, `Win32Window::waker`).

## Alternatives rejected

- *A file in the profile that the window looks at.* It would have to look all the time, and a
  crash leaves it behind.
- *The bus of the desktop (D-Bus activation), or DDE.* Two ways, each on one system, and both let
  others ask for more than a page.
- *Several windows in one process.* It is worth having, and larger than this. The end stays the same
  then.

## Consequences

- There is an end to connect to whenever a window with a profile is open, also while programs may
  not use the browser (ADR 078). That switch is about what a program can do with pages, and this
  end can do nothing with them.
- On Linux a window manager may show that the window wants to be seen instead of bringing it to the
  front. On Windows the program that was started passes on its right to do so.

## Verification

- `crates/px-broker/src/links.rs`: what arrives, who is there, one that says nothing.
- `crates/px-shell/tests/window.rs`, on Windows: a window that was put away opens the page of the
  second start and is there again.
