# 067 — What a site need not send twice (an HTTP cache)

- **Status:** accepted by the implementer.
- **Date:** 2026-12-23
- **Phase:** 3, and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 2 (state is partitioned by top-level site) names
  the cache: below.
- **Dependencies:** none.

## Context

The pages of one site mostly share their scripts, styles and pictures, a few megabytes for
a shop. Without a cache each of them comes again with every page.

A cache is also a place to know a reader by. One that sites share tells each of them where
else the reader has been, by how fast a file comes. And a server can give each reader a
different `ETag`, which comes back to it as a cookie would.

## Decision

**A private cache as RFC 9111 has it, in memory, for as long as the window is open**
(`px_net::cache`). Nothing of it is written anywhere.

**The key is the partition key and the address**: the site at the top, the origin and the
path. The cache cannot be asked with less. It lies below every check: CSP, mixed content,
the tracker list, CORS, CORP and SRI judge a kept answer as they judge a new one. An
answer that was made for another site to share, or without cookies, is kept apart from
the others.

**It is forgotten with the cookies.** When the reader has what sites know of them deleted,
this goes too.

**A reload asks the server.** So does a page that does not say how long it is good for:
the guess that the RFC allows (a tenth of the time since the last change, at most a day)
is for scripts, pictures and the like only.

**Not kept:** anything with `no-store`, an answer to a request with `Authorization` or
`Range`, a body that ends with the connection, a download, anything over 8 MiB. A kept
answer does not bring its `Set-Cookie` again.

**Each site has 64 MiB, and all have 192 MiB together.** In a site, what was used least
lately goes first. When all of them together are too much, a whole site goes, the one that
was away longest. So what a site can find out by filling its room is about itself, and by
filling everyone's, that the reader has used many others since.

## Alternatives rejected

**On disk.** It would save more, and would be a record of where the reader has been that
outlives the window. If it comes, it comes with the reader's say, as cookies do.

**One entry for all sites that use the same file.** That is the cache other browsers have
given up, for the reason above.

## Consequences

- Two requests for the same file at the same moment both go out.
- `stale-while-revalidate` and `Clear-Site-Data` are not followed yet.
