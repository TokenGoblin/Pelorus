# 062 — What sites keep on their own (`localStorage`, `sessionStorage`)

- **Status:** accepted by the implementer. Whether any of it outlives the window is the
  owner's to decide, and until then none of it does.
- **Date:** 2026-12-23
- **Phase:** 13, and daily driver, step 12 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 2 (state is partitioned by top-level site): below.
  9 (nobody states who they are): a page says what is to be kept and never whose it is.
- **Dependencies:** none.

## Context

Many sites do not start without `localStorage`. It is also the second place, after
cookies, by which a site knows a reader again.

## Decision

**It is kept for as long as the window is open, in memory.** Cookies are kept longer only
when the reader turns that on, in words that speak of cookies (ADR 054, 055). Storage does
not slip in under that switch: a site that signs its readers in by storage alone forgets
them when the window closes. Whether the switch should cover both is a question for the
owner, with the wording it needs, and is in `docs/backlog.md`.

**The window has it, and a page has a copy.** Script reads storage without waiting, so a
page is given all of its own (5 MiB at most in each place) before its scripts run. What it
changes is changed in its copy at once and then in the window's. The window puts the
changes of all pages of the origin in one order and tells the others. A page does not
apply another's change to an item for which its own is still on its way, because the
other's came first. So all copies come to be the same, with nobody waiting for a lock.

**The key is the site of the page at the top, the origin, and for `sessionStorage` the
tab.** The origin is that of the answer that brought the document, as the network has it.
A page in a sandbox, a file and a page of ours have none, and get a `SecurityError`.

**There are limits, held on both sides by the same code** (`px_websec::storage`): 5 MiB
for each place with 64 bytes for every item on top, 2 MiB for one item, and 64 MiB for all
sites together, where what was used least lately goes first. What an open page uses stays.

## Alternatives rejected

**Asking the window for every read.** Script would stand still for a round trip each time.

**Leaving it in the page's process.** Pages of one site in two tabs are in two processes,
and a process ends with its last page.

## Consequences

- Two tabs that count up the same item at the same moment can lose one of the two. The
  standard says that they may.
- What a taken process can do with it is what any script of its origin can.
