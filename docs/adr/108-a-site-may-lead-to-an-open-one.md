# 108 — A site may lead to an address that is not encrypted

- **Status:** accepted by the implementer; it follows ADR 104 and 105
- **Date:** 2026-12-25
- **Phase:** daily driver, step 20 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** 8 (fail closed): a redirect from `https` to `http` was refused whatever
  it was for. For a page of its own it is now a way there; for all else it stays refused.
- **Dependencies:** none

## Context

Short addresses, links in mail and old shops are often `https` addresses that answer with an
`http` one. Such a page did not open at all, and the page in its place spoke of a redirect rule.
Since ADR 105 it was worse: a link to `http://old.shop/` was asked for over `https`, and a site
that answers there only to lead back to `http` could no longer be opened from any link, though it
could when the address was typed in full.

The rule was there against somebody on the way who takes the encryption off. That one cannot
speak for the `https` site: its answer is as much its own as the page would have been, and a page
may have links to `http` addresses.

## Decision

- When a site leads from `https` to `http` for a page of its own (what a tab shows), that is a link
  to that address. As with any link, it is asked for over `https` first and openly only when it is
  not there that way. The bar then says "Not encrypted" (ADR 104).
- **What the reader entered does not go along.** A form's body that would be sent on (307 and 308)
  is not sent, and the page in its place says so. One that turns into a plain question for a page
  (301, 302, 303) carries nothing.
- Frames, pictures, scripts and what scripts fetch are refused as before.
- A host on the list of those that are never spoken to in the open is still never.
- After four such turns the page says that the sites send each other round.

## Alternatives rejected

- *A page with a link, as for a site that says nothing over `https`.* There nobody knows who is
  silent. Here the site has said it, and the press would only be in the way.
- *Asking before a form's body goes on.* No honest site does this any more, and a question that
  nobody meets for years is answered without being read.

## Consequences

- A site that leads everything back to `http` is asked twice for each page: once to be told so.
- The `Referrer-Policy` of the answer that leads there is not heeded; that of the page with the
  link is, and it says nothing to an open address unless the page wants it so.

## Verification

- `crates/px-net/tests/safer.rs`: `a_site_may_lead_to_an_open_one_and_takes_nothing_there`.
- `crates/px-net/src/redirect.rs`: the rule itself, which stands.
