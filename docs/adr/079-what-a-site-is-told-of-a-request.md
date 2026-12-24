# ADR 079: What a site is told of a request

- Status: accepted
- Date: 2026-12-24
- Phase: 19 (the network of a real page), which ADR 053 left this to
- Invariants touched: 11 (ADR 055), read against and kept: nothing about the reader is told
- Dependencies: none

## Context

A page can make its reader's browser send a form or ask for an address at any other site, and
that site sees its own visitor. To tell those from its own a site has `Origin`, which many
requests do not carry, and `Referer`, which readers and pages may leave out. Fetch Metadata
Request Headers (W3C) closes the gap: the browser says what kind of request it is, and a page
cannot say it in its place. Every other browser sends it. Sites have come to refuse what comes
without it, a basket or a sign-in above all.

## Decision

1. **`Sec-Fetch-Site`, `-Mode`, `-Dest` and `-User` are sent as the standard has them**, made
   in one place (`px_net::metadata`) of what the checks already know, for every hop, the
   question before a cross-origin request and a `WebSocket`'s opening too.
2. **Only where nobody can listen in**: `https`, `wss` and this computer itself.
3. **`Site` is worked out over all addresses a request went by.** One that has been to another
   site comes from elsewhere, even when it ends where it began.
4. **`User` is said of a navigation that the reader asked for** in the bar or by going back,
   or that followed something they did in the page, which the shell already knows (it is what
   lets a page leave by itself or not).
5. `Upgrade-Insecure-Requests: 1` goes with a page and a frame, everywhere: it says that a
   page over `https` is understood, and gets old sites to lead there.

It tells a site nothing of the reader that it did not have. That a page was typed in or
opened by a link was told before, by `Referer` being there or not.

## Alternatives rejected

**Not sending `-User`.** It is the one that says something about a person: that they pressed
something. A site knows that of its own pages, and of a visit from elsewhere it learns
nothing it can use; some refuse a sign-in without it.

**Sending them over plain `http`.** Anyone on the way could change them, so a site could not
go by them, and the standard says not to.

## Consequences

`px_net::browse::Ask` has `acted`, which the window sets. A page's own `Sec-` headers were
refused already (`px_websec::cors`).

## Verification

`what a request is for is said by the browser` in `crates/px-net/tests/secure_fetch.rs`: each
kind, another site, the way round by another site, plain `http`, and a page that tries to say
it itself.
