# 073 — Answers that go on: read while they come, checked before they are

- **Status:** accepted by the implementer. Amends ADR 060 ("Answers come whole")
- **Date:** 2026-12-23
- **Phase:** daily driver, step 11
- **Invariants touched:** none changes
- **Dependencies:** none

## Context

A page got the answer to what it asked for once all of it was there. Shops send stock counts,
order tracking and the replies of a chat in answers that do not end (`EventSource`), and
frameworks send a page in pieces that are shown as they come. A page that waits for the end of
such an answer waits for ever.

## Decision

**An answer goes on when its beginning says that nobody waits for its end.** It is a 2xx
without a length, not packed, and either of a type that is made for this
(`text/event-stream`, lines of JSON, React's component stream and a few more) or one that may
not be kept (`no-store`). Every other answer comes whole as before, and with that is kept,
unpacked and checked as before.

**What a page may see of it is decided before the first byte is passed on.** The checks are
the ones that every other answer goes through (`Session::may_see`), run on the head: whose the
answer is, whether the other site shares it and with which headers, whether it may be used
here. Of what is refused nothing is handed over and the connection is closed. An answer that
script may not read at all, and one that has to be as its hash says, never goes on.

**In the page it is the same as a stream that a script made.** The body of the `Response` is
a `ReadableStream`; `text()`, `clone()`, `pipeThrough` and the others work on it as on any
other. When a script cancels it, or its signal says stop, the connection is closed. More than
32 MiB that nobody has read is a failure.

**`EventSource` is `fetch` with a reader of ours.** It asks as any script does, so the page's
policy, the list of trackers, the rule about nearer places and the cookie rules hold for it. It
asks for an answer that is not packed. After an end it asks again in three seconds, or when the
server says, up to ten minutes; it stops when the page closes it, when the page is gone, or
when the answer is not news.

**There is a limit.** Twelve answers of a page go on at a time, and they do not use up the
six places for the others. One more comes whole. A server that says nothing for fifteen minutes
is given up.

## Alternatives rejected

- **Every answer as a stream.** Most are small and here at once. Each would cost a message
  for its head and one for each piece, and the store would have to keep what is not whole.
- **Only what `EventSource` asks for.** Pages read the same kinds of answers with `fetch`,
  mostly to send a body or headers with the question.
- **Unpacking while it comes.** Our decoder works on all of an answer, so that what it costs
  is known before (ADR 053). A packed answer that goes on is told of
  at its end; servers rarely pack news, since that holds it up.

## Consequences

- An `XMLHttpRequest` still tells of its answer once.
- A page that listens is asked for by the window a few times a second as one that moves is.
- A page on its way out of the window's memory stops hearing.

## Verification

- `crates/px-net/tests/script_fetch.rs`, `what_goes_on_is_told_of_only_to_who_may_know`:
  the site's own, another's that is shared, another's that is not, one nobody may read, one
  with a hash.
- `crates/px-shell/tests/scripts.rs`: an answer read in pieces, whole, twice and until a
  signal says stop; news with names, numbers, another connection and an end.
- `crates/px-script/src/dom/feed.rs`: what is said is the same however it is cut up.
