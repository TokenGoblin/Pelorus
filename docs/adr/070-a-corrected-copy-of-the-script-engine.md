# 070 — A corrected copy of the script engine

- **Status:** accepted by the owner, 2026-12-23 ("Keep it"), as recommended. It amends ADR
  040, which said that we do not fork Boa.
- **Date:** 2026-12-23
- **Phase:** 10 (script host), and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none. 6 (no JIT) stays as it is.
- **Dependencies:** none that is new. Four crates that we had (`boa_ast`, `boa_engine`,
  `boa_gc`, `boa_parser` 0.22.0) now come from `third_party/` and not from crates.io. The
  other three crates of Boa are the published ones. Since 2026-12-26 `regress` 0.12.0, the
  library that Boa looks through texts with, is a fifth (decision 6).

## Context

The scripts of ordinary pages run into mistakes of Boa 0.22.0. They were found with the
libraries that shops are built with, and by running thousands of made-up programs through it
and through another engine and comparing what came out. The worst of them:

- `break` to a name around a loop, inside another loop, ended the process or the outer loop.
- A function with a default parameter and a `var` of that name threw. Programs that were made
  small are full of these.
- A function in the expression of a `switch` made names inside the `switch` unusable.
- `return` in a `try` gave another value when its `finally` caught an error of a function,
  and about 100,000 caught errors ended the scripts of a page.
- What a place in a program remembers of a property it read or wrote stayed the same after a
  prototype changed. A setter that was gone brought the process down.
- `a - (a = b)` read `a` after it was written.
- JSON more than 128 levels deep was refused, and so was half of a pair of units in a text.
- Recursion that went too deep ended a script, which could not catch it.
- Programs that are written correctly were not read at all: `export { x }` at the very end of
  a file, `import { of }`, a comma at the start of a line of `let`, a call of a function
  named `async`, a parameter like `{[name]: x = 1}`. Of about 90,000 published files 99 were
  refused, among them two that many shops load.

Such a page stands still, breaks or takes its process with it. 0.22.0 is the newest version.
Nothing on our side of the engine can put these right.

## Decision

1. `third_party/` holds the four crates, and `[patch.crates-io]` in the workspace's manifest
   has them used everywhere. The commit that added the folder has them as they were
   published, so everything we changed is one `git diff` (`third_party/README.md`).
2. What may be changed is what a page gets wrong or gets far too slowly. Everything that
   changes what a program does has a test in `crates/px-script/tests/engine.rs`. What was
   made faster: names in large scopes, `var` declarations, putting something after the
   last element of an array, iterators of arrays, maps and sets, going through an array or
   the names of an object without making an object that nobody sees, going through and
   copying the properties of plain objects, objects and arrays that are written out,
   writing a property by a name that is made as the program runs, patterns that are written
   in a function and made ready again at each call, looking through text with them, chains
   of operators in the parser, what a place remembers of properties, asking whether two
   values are the same, what an array makes of itself, what a call asks memory for, copies
   between registers that nothing needs, and how often the collector runs and how much of
   the heap it goes over twice, functions that only give something that is there, calls by
   way of `call`, names written in brackets, the methods of a text, the chain of
   environments, which has no nodes of its own any more, JSON, which was made into a
   program that was then run, `instanceof`, by way of a call, making an object, a property
   at a time, changing and copying
   lists, an element at a time by the letter of the language, the memory of small objects
   and scopes, which keep their first values in themselves, and putting a pattern to all of
   a text, which began from the rest of the text at every letter. No feature is added, and no `unsafe`.
3. **Security updates.** Advisories go by the name and version of a published crate, and the
   tools say nothing about a crate in a folder (tried with `cargo deny` and a crate that has
   an advisory). So `third_party/published/` names the same crates as they were published,
   in the same versions, and `cargo xtask supply-chain` asks for advisories and withdrawn
   versions of those. It fails when a copy has a version that is not named there. A gate
   that fails for this is mended first, before other work: take the version that has the
   correction, or the correction alone when there is no such version yet.
4. **A new version of Boa.** Put the four crates in as published, in a commit of their own.
   Take the pin in `px-script`, `third_party/published` and the exemptions along. Run
   `tests/engine.rs` and test262: what still fails is put in again, and the rest of our
   changes is left out.
5. **When the copy goes.** Its makers may put the same mistakes right. When everything in
   `tests/engine.rs` passes with the published crates and pages are not slower for it, the
   folder and the patch go, and we use theirs again. The test stays.

6. **The library of patterns** (2026-12-26). `regress` is not by the makers of Boa, though
   nothing else here uses it. 45,000 made-up patterns were put to it and to another engine,
   and four mistakes came out that nothing on our side can put right:
   - A loop inside a loop that matched nothing never came to an end, and took ever more
     memory: `/((.*)*)*0/s` on any text without a `0`. A page that has one stands still
     until its script is stopped.
   - `[\W]` with `i` took `k` and `s` for signs, by way of the sign for kelvin and the long
     s. `/[\W_]+/gi` is how many pages make an address of a title.
   - `[\ud800-\udbff\u0000-\u00ff]` lost what comes after the half of a pair, and an
     optional half of a pair could not be left out in a text of ASCII.
   - A group that names itself (`(a*\1b)`) had what it held in a turn that was given up.
   - With the `v` flag two different signs could not be next to each other in a set (`[:;]`), so
     that a file with such a pattern did not run at all. `[a&b]` lost the `a`, `[\b]` was the
     letter, `\q{a}` stayed in a set that is turned over, `\q{}` was dropped, `\P{Lu}` and sets
     that are cut or taken away from each other did not go by every case with `i`, and outside a
     set the flag did not count as one that `u` is like. 6,000 made-up sets were compared.
   - `\u{61}` without a flag is `u{61}`, and `\u+041` is no escape.

   Of the patterns that still differ, all but one are a mistake of the other engine, which
   finds a place in the middle of a pair with `u`. The one that is left is a reference with
   `u` that ends in the middle of a pair. Everything above goes for this copy too: the
   published version is in `third_party/published`, and it goes when its makers have put the
   same right. Again no feature is added, and no `unsafe`.

   24,000 made-up calls of what texts, numbers, dates and lists have were compared in the same
   way. What came out of that is in Boa itself: numbers past 2^63 in lists of 8 and 16 bits,
   `1 ** NaN`, `10 ** 25`, rounding of two that are as near in `toPrecision` and
   `toExponential`, and `BigInt("1_000")`.

   And 40,000 made-up programs. Those that make functions out of texts lost what they say of
   themselves. An iterator that throws in the middle of a pattern, or as a loop over it is
   left, took the iterator of the loop around it along: the next turn of that loop ended the
   process, so any page could end its own. A generator that is told to `return` did not let go
   of what its loops go through. `eval` in a method got other names than those around it, or
   ended the process too. A write to a name before its `let` was let through.

   And 70,000 made-up texts, which are programs or are not, went to both parsers. Refused were
   `of => of.x` and `async => 1`, where a word is a name, a `;` that ends the statement of an
   `if` or a `do` from the start of the next line, and `[(a)] = b`. What is still refused is a
   call that something is assigned to, `f() = 1`. That can be read and throws when it is run.

   A list of what every large browser offers was held against ours. In the engine `RegExp.$1`
   and its like were missing, which say what a pattern found last. A function that writes dates
   by a format, copied from page to page for fifteen years, reads them. No specification has
   them, and every other engine does; a page that finds nothing there writes `undefined` into
   its dates. That is something a page gets wrong, so it is put right here (decision 2).

   Three late changes to the language are in as well: `sort` asks nothing about a list of one,
   `Promise.try` gives back the promise that it is handed, and `take` and `drop` of an iterator
   refuse a number that no list is long enough for. A library that mends browsers looks for
   each of them, and where one is missing it puts its own, slower program in the place of ours.

The mistakes are not reported to the makers of Boa or of `regress` yet. That speaks for the owner in public,
so it waits for the owner's word.

## Alternatives rejected

- **Leave it as it is.** Pages of shops, which come first, stand still or break until
  somebody else has mended this.
- **Rewrite what a page sends before it runs.** That is a second compiler, and it cannot put
  the memory of properties or the lost return values right.
- **Patch files that are applied when it is built.** Cargo has no such step. A script of ours
  would run before every build, and what is built would be nowhere to be read.
- **A repository of our own for the fork.** It would be one more place to trust, and an update
  would take two steps in two places.

## Consequences

- The repository has 9 MB more of source that is not ours. It is not in the counts of
  `cargo xtask count-lines` for our crates, and the rules for our crates (`forbid(unsafe_code)`,
  no `unwrap`) do not go for it. The process that runs scripts is locked down as before.
- Every new version of Boa costs work to merge. That is the price.
- cargo-vet treats the copies like the published crates: nobody has audited them, and the
  exemptions say so.
- Left as it is, being rare: a name that another `case` of the same `switch` declares can be
  read before it is there, and a program whose text
  has 10,000 brackets inside each other brings its process down.

## Verification

- `cargo test -p px-script --test engine`: every mistake above. With the published crates
  these fail.
- `cargo test -p px-script --test test262`: what the engine gets right of the selected tests
  is the same with the copy as without.
- `cargo xtask supply-chain`: advisories for the published versions, and the count of
  `unsafe` in the copies against the baseline.
