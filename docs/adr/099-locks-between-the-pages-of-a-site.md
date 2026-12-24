# ADR 099: Pages of a site take turns, by the window's word

- Status: accepted
- Date: 2026-12-24
- Phase: 20 (what sites need, ahead of the forty)
- Invariants touched: 2 (state by top-level site), 8 (fail closed), 9 (authority from the channel)
- Dependencies: none new

## Context

A shop that is open in two tabs renews a sign-in from both. Many sites use a token that is good
for one renewal: the second tab then holds one that is spent, and the reader is signed out.
What sites use against it is `navigator.locks` (Web Locks): only one page at a time has the
lock of a name. Libraries for signing in look for it, and without it some fall back to a timer
in `localStorage`, and some fail.

Which pages of a site are open is known to no page process: each tab may have its own.

## Decision

The window keeps the locks. A page says `Lock { number, name, shared, wish }`, `Unlock` and
`Locks`; the window answers `Locked { number, got }` and `Locks { all }`.

- Those that share locks are those that share what the site keeps: the same page at the top
  and the same origin, which the window works out from who answered and not from what the page
  says. A page of no site, as one in a sandbox, has none, and its script is told so with a
  `SecurityError`.
- They are given in the order in which they were asked for, and to several at once if those
  say that they share.
- A lock ends with its page, however that ends: closed, left, or its process gone.
- A page that has a lock or waits for one is not put aside when the reader goes on to another
  page. It could not let go of it there, and the others would wait for good.
- A page has at most 1000, and `query()` tells of at most 200.
- `query()` says which page of the site has which by a number from 0 among those that have
  one now. It says nothing of how many tabs the reader has.

## Alternatives rejected

- **Locks for one page alone.** Then two tabs both have it, which is worse than none: the
  site believes that it is safe.
- **Leaving it out.** Sites that find no locks go on without them, and sign the reader out.
- **Putting it into `localStorage` for them.** That is what the sites' own timers do, with
  the race that locks are there to end.

## Consequences

- A page that is loaded in a tab runs before the one it takes the place of is gone, so it
  waits for a lock of that one for a moment, where in other browsers it would have it at once.
- A page process that lies can only take the locks of its own site, which any page of the site
  may do (`steal`).

## Verification

`shell::locks` tests the turns, taking, and the limits. `pages_of_a_site_take_turns` in
`crates/px-shell/tests/scripts.rs` has tabs of one site and another wait for each other, take
from each other and go. `px-hostile` asks for and ends more than there are. The messages have
seeds in `fuzz/corpus/page_vocab`.
