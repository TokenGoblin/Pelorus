# 056 — Bookmarks and history

- **Status:** accepted by the implementer; it follows ADR 055, which is the owner's
- **Date:** 2026-12-22
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 5 (silence): nothing here is sent anywhere.
  11: history starts on its private side.

## Context

A browser used every day has to find a page again. The two lists that do it differ in who
makes them: a bookmark is there because the reader made it, history is there because they
went somewhere. ADR 055 has whatever keeps least be the default.

## Decision

**History is of this window and in memory** until the reader turns on "Keep history after
closing", which is off. Then it is written to the profile, at most every half minute and
when the window closes. Turning it off deletes the file and empties the list. "Forget
all" does the same to the entries and leaves the switch.

**A bookmark is saved when it is made**, with no switch, because making one is asking for
that. The panel says where it goes and that the file is not encrypted yet, also while the
list is empty.

**What is recorded:** a web page that arrived, by its address and title, once for each
time the reader goes there. Not one that failed, not going back or forward to it, not
reloading it, and none of the product's own pages. No times other than the last visit and
how many there were. 5,000 addresses at most; the one left alone longest goes first.

**What is offered while an address is typed** comes from these two lists and nowhere
else: every word typed is in the address or the title. Nothing typed leaves the computer
before Enter. Nothing is filled in ahead of the caret and no offer is chosen until the
reader goes to it, so Enter means what was typed.

**The files are text**, one entry to a line, so what is kept of a person can be read by
that person with anything. A bookmarks file that cannot be read is left as it is and
bookmarks cannot be changed: writing over it would lose them all.

## Alternatives rejected

**In the encrypted store beside cookies** (`px-store`'s `Store`). It holds data by the
site that left it, and these are not a site's. When the profile is encrypted at rest they
go with it.

**No history at all by default, in memory either.** Back already remembers the window's
pages, so it would hide the list and not the fact.

**Completing the address in place.** Enter would then go somewhere that was not typed.

## Consequences

Someone who never opens Settings starts with an empty list each time, and the panel says
so. Two windows at once have one profile between them, so the second sees no bookmarks
and says why; that ends with the process split.
