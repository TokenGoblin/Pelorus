# 115 — What a server may get wrong

- **Status:** accepted by the implementer; it changes what ADR 015 refuses
- **Date:** 2026-12-25
- **Phase:** daily driver, step 20 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 8 (fail closed): what says where an answer ends, and what
  could put one header into another, is refused as before.
- **Dependencies:** none

## Context

The reader of HTTP/1.1 refused an answer for any line that was not as the standard has it: a name
with a space in it, a value in Latin-1, a header that goes on on the next line, a length that is
said twice. Every one of these is out there, on shops as much as on old devices, and other
browsers show the page. Here there was none, and an address that works everywhere else looked
broken.

The reason to be strict is that two readers of the same bytes may see another number of answers in
them. That needs a second answer on the same connection for one to be taken for a part of the
other, and it is only about what says where an answer ends.

## Decision

- **A line that is no header counts for nothing**, and the others count. One that goes on on the
  next line is put together. A value that is no UTF-8 is read as Latin-1, a byte for each letter.
  A NUL or a CR within a line is refused, and so is any wrong line that says something of
  `Content-Length` or `Transfer-Encoding`.
- **What the standard has one reading for is read so, and is the last on its connection:** both of
  these headers at once (`chunked` counts, RFC 9112, 6.3), a space before the colon of either, and
  the old word `identity`. A length that is said twice and is the same is one length.
- **A page or a picture may end without what TLS says at an end**, where nothing said how long it
  was: many servers just hang up. A page is whole when its last tag is there, however long it was
  said to be. Anything that runs or is saved ends as it said, or is not there.
- **A word in `Content-Encoding` that is no coding says nothing** (`utf-8`, `none`), and what does
  not begin as gzip does was not packed.
- An answer may have 256 headers, one of them 64 KiB, and 256 KiB together. A piece of a body that
  comes in pieces may be of any size, and is taken as it comes.

## Alternatives rejected

- *Go on refusing.* It would be right about the standard, and nobody would be safer for it.
- *All that others let pass*, such as a script that was cut short. Who can cut a connection could
  leave out the end of a program.
- *Tell the reader of each slip.* It is not theirs to mend.

## Consequences

- A page whose connection was cut before anything said how long it was looks whole. That is so in
  every browser, and was so here without TLS.
- A header of a site's that keeps it safe and is no header (`Content-Security-Policy default-src`,
  with no colon) is not there, as for everybody else.

## Verification

- `crates/px-net/src/http1.rs`: each of these, and what is still refused.
- `crates/px-net/tests/transport.rs`, `many.rs`: the connection after it, and how things may end.
- Fuzz targets `http_response`, `http_chunked`, `net_talk`.
