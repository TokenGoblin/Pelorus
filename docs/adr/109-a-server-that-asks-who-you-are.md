# 109 — A server that asks who you are

- **Status:** accepted by the implementer; it follows ADR 083 and 104
- **Date:** 2026-12-25
- **Phase:** daily driver, step 20 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 2 (what is kept is kept by site): what is told a server is
  for one origin on the pages of one site. 5: nothing asks but a page that the reader went to.
  11 (ADR 055): what others can read is said before it is typed.
- **Dependencies:** none

## Context

Routers, network drives, cameras and sites that are not open yet ask for a name and a password in
HTTP itself (RFC 9110, 11): the answer is 401 and says how it wants to be told. All that the
reader got to see was the page that comes with it, if there was one, and no way in.

## Decision

- When a page that a tab shows is answered so, and the server takes the plain way (`Basic`, RFC
  7617), the window asks over that page: first for the name, then for the password, in the panel
  that pages ask with (ADR 083). A password is dots, is not copied or cut, and no input method sees
  it. A program that reads the window for the reader is told the dots.
- **The words are the window's.** What the server calls itself (`realm`) is not shown: it is text
  of a stranger in a place where a password is typed. Who asks is the address, as the window knows
  it.
- Where the address is not encrypted, the panel says that others on the network can read what is
  entered (ADR 104).
- What was entered goes with each request to that origin from the pages of that site that carries
  cookies too, until the window closes or the server does not take it. It is in memory only and
  shows in no message of an error.
- A picture, a frame or a script that is answered so brings nothing up. Neither does a tab that a
  program opened (ADR 078), which has nothing of what the reader entered elsewhere.

## Alternatives rejected

- *Both fields at once.* The panel has one field. Two steps are as many keys, and nothing in the
  window had to be made anew.
- *Ask for what is in a page as well.* Others did, and it was used to get at passwords: a picture
  from elsewhere in a page that people trust, and a panel that comes up over it.
- *A name and a password in the address* (`https://me:secret@…`). They would be in the history and
  in what is copied.

## Consequences

- `Digest`, which some cameras still want alone, is not there: it is in the backlog.
- The panel for signing in looks like the one of a page that asks something. What it is headed by
  tells them apart, and the box around a page's words is not there.

## Verification

- `crates/px-shell/tests/doors.rs`: in, not in, not taken, what else is told, what is not.
- `crates/px-net/src/doors.rs`: which servers take it, and for whom it is kept.
- `crates/px-ui/src/saying.rs`: the dots.
