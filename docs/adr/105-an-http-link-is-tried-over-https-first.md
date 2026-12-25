# ADR 105: A link to an `http` address is tried over `https` first

**Status:** accepted
**Date:** 2026-12-25
**Phase:** daily driver, steps 1 and 7
**Invariants touched:** 8 (fail closed), 11 (nothing tricks the reader, ADR 055)
**Dependencies:** none

## Context

The list of hosts that are never spoken to in the open (`px_net::hsts`) has 95,000 names. Links that
still say `http` lead to many more sites that have long been there over `https`. Most answer the open
request with a redirect. Whoever runs a network on the way has then read the address, and could have
sent anything else in its place.

## Decision

- A page at an `http` address is asked for over `https` first. When that is there, it is the page,
  and its address is what the bar shows.
- When it is not there (no connection, no valid certificate, nothing said within three seconds, or
  an answer of 400 and up) the page is asked for as the link has it. Nothing is asked of the reader:
  this is what they would have got before, and the bar says "Not encrypted" (ADR 104).
- A host that did not answer over `https` is not asked that way again until the browser closes, so
  the wait is had once. This is in memory only and no page can find it out.
- **It never goes the other way.** An `https` address is not asked for over `http`, whatever fails.
  Neither is a host on the list. Invariant 8 is about these, and it stands. (A site that itself
  leads to an `http` address is ADR 108.)
- When the reader asks for an `https` address, or for a name alone, and the site turns the connection
  away or says nothing, the page that says so has a link to the `http` one, and says what that
  costs. It is not there for a certificate that is wrong: that is no old site, but somebody else,
  or a site that wants to be spoken to safely.
- As it is written goes: an address that the reader wrote out with `http://`, which is their way
  past this; one that they go back to or load again; what is in a frame; a form with a body, which
  must not be sent twice; another port than 80; an address in numbers; and names that are nobody's
  on the internet (`.local`, `.internal`, `.home.arpa`, `.test` and such).
- What a download took is not asked for a second time.

## Alternatives rejected

- *`https` only, with a page that asks before anything else is opened.* It is the safer rule and
  belongs behind a switch: for everybody it is one more thing to press away.
- *Remember what a site says in `Strict-Transport-Security`.* What is kept of each site for longer
  than a session is a mark that a site can read back. With this and the list, it adds little.

## Consequences

- A site that is only there over `http` is asked for twice, once in a session.
- Somebody on the way can still stop the first request and have the second. Then the bar says so.

## Verification

- `crates/px-shell/tests/forms.rs`: `a_site_that_only_speaks_openly_is_a_link_away`.
- `crates/px-net/tests/safer.rs`: which way each kind of address goes, what comes after each way of
  failing, and a server that says nothing.
