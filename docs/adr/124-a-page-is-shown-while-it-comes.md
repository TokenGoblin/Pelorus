# 124 — A page is shown while it comes

- **Status:** accepted by the implementer
- **Date:** 2026-12-25
- **Phase:** daily driver, step 13 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 2 (state by site): the connection's place and the rules of
  the document are known before a byte of it is handed over. 8 (fail closed): what the head of an
  answer forbids is refused before anything of it is shown.
- **Dependencies:** none

## Context

A page was fetched whole, unpacked whole and given to its process whole. Shops send the top of a
page first and what they have to look up after it, and a server that takes three seconds for its
last line kept everything from the reader for three seconds. An answer that was packed could not
be read before its end at all, so news that a server packs never came (ADR 073).

Pictures were asked for once every script of the page had run. In an interpreter that can be long
after the page could be read.

## Decision

**Whatever is packed is unpacked as it comes** (`px_compress::stream`). There is one decoder for
each format: a machine that goes on as far as the input goes, undoes what it was in the middle of,
and goes on from there when there is more. It keeps only what the format lets it copy from. A
thing that needs more bytes is not tried again for each of them, so bytes that come one at a time
cost no more than a quarter more each time.

**A navigation says when a page begins** (`px_net::browse::Coming`): once the head of an answer
with a status of 2xx and the type of a page has been through every check that an answer goes
through, with the place it came from (ADR 061) and the document's rules. Its cookies are kept then
and not again at its end, by when its scripts may have changed them. The body goes on to the
window as it comes, and is kept beside that for the cache as ever. A second thread answers for
what the page needs meanwhile.

**The page's process begins with what it has** when 50 ms have not brought the rest, and once the
head of the page is whole: what stands there is about all of it. It reads on as more comes, after
a tenth of a second, then two, up to one, because everything on the page is laid out again each
time. Scripts run where they stand, `defer` and `DOMContentLoaded` wait for the end. A page that
is there within 50 ms is read as before.

**What there is when the connection breaks is what there is,** as with a page whose last tag is
there (ADR 115). The reader's Stop does the same.

**Pictures in the markup are asked for before scripts run,** and give way to everything else in the
queue: two of the connections to a server, and two of all there may be, are never theirs.

## Alternatives rejected

**Beginning with the first byte.** Most pages are here in a few pieces within a moment, and would
be read, styled and laid out twice for nothing.

**A flag for the last piece in the network's own messages.** The body already had one.

## Consequences

- A page can be seen and used while its tab still says that it loads.
- What a script does at the end of the body may come later than the first sight of the page, as
  everywhere.
- A body that is not one of a page, and one that can be kept for the next time, still comes whole
  to scripts (`fetch`).

## Verification

`crates/px-compress/src/stream.rs`: the reference encoder's streams in pieces of every size, and
every damaged one the same as whole. The fuzz target `decompress` compares the two for any input.
`crates/px-net/tests/coming.rs`. `crates/px-shell/tests/loading.rs`:
`a_page_is_shown_while_it_comes`, also with a connection that breaks and with Stop.
