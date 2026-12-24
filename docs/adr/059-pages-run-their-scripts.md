# 059 — Pages run their scripts

- **Status:** accepted by the implementer; its privacy choices follow ADR 055, which is
  the owner's
- **Date:** 2026-12-23
- **Phase:** 11, and daily driver, step 11 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 1 (hostile content in sandboxed processes):
  scripts run in the page's own, never in the window's. 6 (no JIT): the interpreter only.
  9 (nobody states who they are): a page says which address it is at, and the window
  checks it. 11: below.
- **Amends:** ADR 040, decision 1 (`px-page` depends on `px-script` too) and the first
  layer of its limits.
- **Dependencies:** no crate is added to the tree. Three that were in it are named
  directly, see the end.

## Context

A script host has been in the content process since phase 10 with nothing to work on, and
since ADR 057 the pages are read in that process too. Most of the web is unusable without
the two together.

## Decision

**One document, lent back and forth.** `px-page` keeps a document alive (`Live`) and lends
it to its scripts for as long as one of them runs. Scripts see the tree itself
(`px_dom::Arena`) through interfaces that are generated from WebIDL (`px-bindings`); none
is written by hand. What needs a style or a place asks `px-page` for it (`px_script::
Outside`), which lays out then, if anything changed. What a script wants done (`Ask`) is
done after it has ended, so nothing changes under it.

**A page asks and the window decides,** as before. New in what it may ask: a script from
the network, to go somewhere, to load itself again, to go back, to be called by another
address, to set a cookie. For these the window assumes that the site has the process:

- a script is fetched like everything else, under the policy the document came with, and
  one from another site that is plainly a page or data is not handed over;
- a page is only at an address of its own origin (`shell/going.rs`);
- cookies kept from scripts (`HttpOnly`) are not sent to the process at all, and none that
  it sets can replace one;
- the policy is told to the process, which follows it for what it already has (inline
  scripts and styles, handlers, `eval`, `data:`).

**A page cannot work against the reader** (ADR 055):

- What it leaves by itself is not left behind it: going somewhere with nothing done by the
  reader takes the place of the page in the history, and places it adds by itself are
  passed over when the reader goes back.
- It cannot stop or replace a load the reader has asked for.
- It cannot have a form sent again by loading itself again.
- `window.open` opens nothing. `alert`, `confirm` and `prompt` show nothing and answer as
  if closed. There is no way to ask on leaving (`beforeunload`).
- It hears of nothing that the reader does elsewhere, and the clipboard is only read when
  the reader pastes.

**Scripts are told little about the reader.** Time is in steps of 100 µs with jitter
(ADR 040). The screen is the window. The language is English (US), the browser is the one
every other user of this browser has, there are four processors whatever there are, and no
plugins, fonts, devices or batteries are listed. `document.referrer` is empty: the site's
server is told as much as ADR 058 lets it, and nothing needs its scripts to be told. The
time zone is the computer's, because a page with the wrong time is wrong for its reader.

**The limits are those of the web and not of a test.** ADR 040 set 10 million loops in a
call and calls 256 deep, and stopped all script for good at the first that went over.
Ordinary programs do. For a page it is 100 million loops, and only the script that went over
is ended, three times. Calls go 10,000 deep, about as deep as in other browsers, or until
three quarters of the 64 MiB of stack that the thread has are used, whichever comes first.
A program that goes deeper gets a `RangeError` that it can catch, like everywhere
(`tests/page_limits.rs` goes down every way through the engine on a quarter of that
stack). At first it was 1,024 deep, and the script ended there. The watchdog is what it
was: ten seconds without a pause ends the process, and the tab says so.

**A page that rests costs nothing.** It says whether anything goes on in it, and the
window looks at it only then. A page that is not seen has its timers run once a second and
draws nothing; one that was put aside in the history stands still.

## Alternatives rejected

**Scripts in a process of their own beside the page's.** Every property read would be a
message. The boundary that matters is around the site.

**A copy of the tree for scripts.** Two trees that must agree, for one that is lent.

**A switch to turn all scripts off.** Worth having, for one site or for all, and cheap now.
It is a question of what Settings says and shows, so it comes with the next look at that
panel; see the backlog.

## Consequences

- `px-page` links the engine, so `px-content` still does and nothing else may
  (`tests/script_confinement.rs`; the window is now among those that are checked).
- A bug in the engine is a bug in the process that has the page. It is one site's.
- What is not there yet is in `docs/backlog.md`.

## For a dependency ADR, additionally

`url` 2.5.8 (`px-script`), `stylo_traits` 0.21.0 and `cssparser` 0.37.0 (`px-css`).

- **What they do:** addresses as the web writes them; the mode a property's value is read
  in; the input a media query is read from.
- **Why not write it:** the CSS engine uses these very types, and has them in its
  signatures. It does not re-export the two of them. Addresses that differ between scripts
  and the rest would be a hole.
- **Transitive dependencies added:** 0. `Cargo.lock` gains no package.
- **Unsafe-line count, audit status:** unchanged; all three were in the closure.
