# 066 — `Intl` in English, written here, and a clock without a place

- **Status:** accepted by the implementer. It changes one thing ADR 040 left open: `Intl` is
  there for a page. `Temporal`, WebAssembly and `SharedArrayBuffer` stay away.
- **Date:** 2026-12-23
- **Phase:** daily driver, step 7
- **Invariants touched:** none changes. It adds no crate.

## Context

ADR 040 left Boa's `intl` feature off: 31 more crates and the data of every language, for
"some pages". Tried against what shop pages use, it is most of them. A price is written with
`Intl.NumberFormat`, a delivery date with `toLocaleDateString`, "3 reviews" with
`Intl.PluralRules`, and a page that calls one that is not there stops where it stands: the
list of products is never drawn. Feature detection is rare, because every browser has had
these for ten years.

## Decision

**What pages use of ECMA-402 is written here,** in `px_script::intl`, and put in a page when it
is opened: `NumberFormat`, `DateTimeFormat`, `PluralRules`, `RelativeTimeFormat`,
`ListFormat`, `Collator`, `DisplayNames`, `Locale`, and `toLocaleString` and `localeCompare`
over them. It comes to about three thousand lines and no crate. A script host without a page,
which is what Test262 runs in, still has none.

**The only language is English,** in four kinds: that of the United States, Canada, Britain and
Australia. The standard says what happens with one that is not there, and it is what a page
gets: the browser's own is used, `resolvedOptions()` says so, and `supportedLocalesOf` leaves
it out. A German shop shows its prices as an American one would. That is worse than German and
better than nothing at all. Numbers are exact: they are rounded as digits and never as
floating point.

**A page is not told where the reader is.** `Date` and `DateTimeFormat` go by UTC on every
system. Until now the offset of the computer was given on Windows and UTC on Linux, by
accident of a library. A time zone is one of the first things a tracker writes down, so it is
not given, as privacy comes first. **What this costs:** a page that shows "today at 5 PM" by
the reader's own clock shows it by UTC. A page that names a zone, as most shops do for their
own deliveries, gets it: the zones people live in are listed by name, with the rules by which
clocks change now. One that is not in the list is UTC, and says that it is.

## Alternatives rejected

- **Boa's `intl_bundled`:** every language, for 31 crates that would all have to be looked at.
  It is still the way to more languages if the owner wants them, or the same tables grown.
- **Giving the offset of the computer:** what other browsers do. It could be a switch, off
  until somebody turns it on, with what it costs said beside it (ADR 055).
- **A polyfill in JavaScript:** the project is Rust, and it would be a script of ours in
  every page.

## For the owner to decide

1. Whether there should be a switch that tells sites the reader's time zone.
2. Which language should be next, if any.
