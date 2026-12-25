# 117 — Links that go by way of whoever counts them go straight there

- **Status:** accepted by the implementer; it follows ADR 055 and 058
- **Date:** 2026-12-25
- **Phase:** daily driver, step 10 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 4: the list comes with the browser. 11: the private
  side is the default, and the switch says what it does.
- **Dependencies:** none. `px-block` uses what `px-websec` has for `data:` addresses.

## Context

Search engines and social sites do not link to a result but to an address of their own, which
notes who went where and sends them on. ADR 058 left that as it was: the visit is not to a
third party, so no rule about those applies. The address nearly always says in the open where
the link leads.

## Decision

**A link to such an address goes to the one that it names,** and nothing is asked of whoever
counts. That is decided where the marks of a link are taken off (`px_net::secure`), for a link,
for a typed address and for each step of a redirect, up to four in a row. The marks of what
comes out are taken off as before.

**Which they are** is a short list of our own (`crates/px-block/lists/between.txt`): a host, a
path and the name of the parameter. The host is compared whole, so a name that only looks like
one is none. Only an `http` or `https` address without a name and a password is taken.

**The switch for trackers** in Settings is the switch for this too, and its words say so. A site
that the reader lets have everything counts its links again.

## Alternatives rejected

**Links that pay whoever recommended a product.** They go by way of others as well, and it would
be as easy. A reader may count on that: a shop gives money back only when it is told where the
buyer came from, and some want the one who wrote the review to be paid. Nobody would see why it
failed. They keep nothing of the reader's here but what they are told themselves (ADR 054).

**What looks after a reader's mail,** where a link goes by way of a check for fraud. That is a
service, not a count.

**Guessing.** Any parameter with an address in it could be a way on. It could also be where a
sign-in returns to.

## Consequences

Some of these addresses warn of one that is known for fraud before they send anybody on. That
warning is not seen. The address bar says where a page is, and what the reader enters there goes
to nobody else.

An address whose company changes how it writes it is asked again until the list follows.

## Verification

`crates/px-block/src/between.rs` (each kind, one through another, and what only looks like
one), and `crates/px-shell/tests/trackers.rs` (that the one between is not asked, by a link and
by a redirect, and that it is again when the reader lets a site have everything).
