# 058 — Trackers are not loaded

- **Status:** accepted by the implementer; it follows ADR 055, which is the owner's
- **Date:** 2026-12-23
- **Phase:** daily driver, step 10 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 4 (the network is for pages and patches): the
  rules come with the browser and none are fetched. 11: the private side is the default.
- **Dependencies:** none new. `px-net` now uses `px-block`, which is first-party and does
  no I/O.

## Context

Cookies and connections are kept apart by site (ADR 054), so a company that is on many
sites cannot put its visits together by them. It still sees every visit, with the
reader's address and the page it was on. `px-block` could decide what not to ask for, and
nothing asked it.

## Decision

**What is there to follow the reader is not requested,** from the first start, with a
switch in Settings that says what it costs. It is decided in the one place where every
request is (`px_net::secure`), at every step of a chain of redirects, before a name is
looked up. Going to such an address oneself is never stopped.

**The rules are our own list** (`crates/px-block/lists/known.txt`), about 230 companies
written from what is generally known. Each is about what one site loads from another. A
company's address that also carries what a reader came for (video, maps, sign-in, fonts,
payment) is not on it.

**A link to another site loses its marks** (`fbclid`, `gclid`, `utm_` and the like,
`px_block::params`), typed, followed or sent on by a redirect. What is left is the
address the bar shows. A site's links to itself and everything a form sends stay as they
are.

**Another site is told at most which site the reader comes from,** not which page, also
where a page's own policy would tell it more.

**One site can be let have everything** from the menu, until the window closes. It is not
kept, because a list of such sites says where the reader has been. The same line of the
menu has the number of requests that were not made for the page. Nothing else says so: no
badge, no total, no page that praises the browser for it.

## Alternatives rejected

**Shipping EasyList and EasyPrivacy.** They know far more, and `px-block` reads them. They
are under the GPL or CC BY-SA, which has to be weighed with the project's own licence
(open decision 9), and they are out of date in weeks without a fetch that the reader has
agreed to. This is the owner's to decide.

**Off until asked for.** The private side is the default.

**Hiding what an advertisement leaves behind.** That is cosmetic filtering, which
`px-block` does not do. An empty place stays empty.

## Consequences

- Some page will miss something. The menu says what to try, and the switch is there.
- A tracker under the site's own name (a `CNAME`) is not seen by its name. `px_block::cname`
  could tell, and the resolver does not show it the names on the way.
  **Amended 2026-12-26:** the common ones are known by how they ask (`lists/disguised.txt`):
  the form of such an address is that of the other company's own program. A site's own
  counting, for itself, is not on that list. ADR 133 has the system asked for the names.
- No script runs yet, and most trackers are scripts. The list is about them already.
- **Added 2026-12-26:** pages wait for some of them. Google has sites go to the next page once a
  click is counted, by a function that is handed over with the count, so a link to a product did
  nothing. In place of `gtm.js`, `gtag/js`, `analytics.js` and Tealium's
  `utag.js` a page gets a few lines of ours
  (`px_block::standin`) that call such functions and end what hides the page meanwhile. They
  send nothing and keep nothing, and the request still counts as not made.
