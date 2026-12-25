# 123 — The browser says what it keeps and what it sends

- **Status:** accepted by the implementer; it carries out ADR 055
- **Date:** 2026-12-25
- **Phase:** 19, and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 3 (the UI does not move): the menu gets one row at its
  end. 11 / ADR 055: nothing says that it does what it does not, and what is not covered is said
  in the same place.
- **Dependencies:** none

## Context

There was a page about privacy, written before there was a browser. It spoke of an update check
that is not there, and of names that are looked up apart for each site, which the system does for
all of them together. So it was in the repository and in no window (ADR 112), and the switches in
Settings were the only place that said anything.

## Decision

**"Privacy" at the end of the menu** opens a page of ours in a tab. It says what stays on the
computer, what is sent and to whom, what sites are told, and then, as large, what others can still
see and what the browser cannot do. `about:version` is one link further, and says what is so of
updates: there are none yet.

**Only what is so in this version is on it.** Each sentence was held against the code. One that
stops being so is changed with the code that changes it, and a test names those that may not go:
that the list of trackers is a list, that every site sees a network address, that Windows asks
Microsoft for certificates, and that nobody outside the project has checked any of it.

**It is not on the page of a new tab,** which stays silent (invariant 5), and nothing else points
to it.

## Alternatives rejected

**A page that praises.** Numbers of trackers stopped, marks and shields make people feel safer
than they are.

**Showing it at the first start.** Who wants to know finds it, and who wants to go somewhere is
not held up.

## Verification

`crates/px-pages/tests/pages.rs`: `privacy_page_says_what_is_kept_and_what_is_not_covered`.
`crates/px-shell/tests/places.rs`: `the_menu_has_a_page_that_says_what_is_kept`. The pages
`ui-page-privacy-*` in the render baselines.
