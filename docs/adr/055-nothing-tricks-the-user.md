# 055 — Nothing tricks the user, and privacy comes first

- **Status:** accepted by the owner, 2026-12-22, in these words: "We want nothing that
  tricks a user into anything. Privacy is number 1"
- **Date:** 2026-12-22
- **Phase:** all
- **Invariants touched:** adds 11. None of the others changes; 5 (silence) and 8 (fail
  closed) already say part of it.

## Context

The product has started to have settings and to ask questions. Until now everything it
showed was a page or a fact, and how a choice is put is where browsers go wrong: a
default that gives something away, a "Not now" that asks again tomorrow, a button that is
large on one side.

## Decision

The owner's rule holds for every setting, question, message and label:

1. **The private choice is the default.** What tells others least and keeps least is how
   a setting starts out, and what a missing, unreadable or half-written setting means.
2. **What a choice costs is said beside what it gives**, in plain words, before it is
   made and in the same words after. If something is unfinished ("not encrypted yet"),
   that is part of what it costs.
3. **Nothing pushes.** No recommended side, no larger or brighter button for the answer
   somebody would like, no asking again, no reminder that a switch is off. Only the
   reader's own press changes a setting. Where a question has a harmless answer, the
   keyboard starts on that one.
4. **Undoing is as easy as doing**, in the same place, and does what it says: what was
   kept is deleted, and if that fails the reader is told.
5. **Nothing says it does what it does not.** A control for something that is not there
   yet is not shown, and neither is the promise of it.

## What was already built

Checked on the day of the decision. Three things broke rule 5, and are changed:

- the empty address bar read "Search or enter address", and there is no search. It reads
  "Enter an address", and so does the new tab page (there is one since ADR 113);
- the page for a load that failed said "Nothing is wrong with your browser", which nobody
  had looked into. It gives the reason and says that nothing was run, which is so;
- it also said that a rule of the reader's could be changed "in settings", where there is
  no such rule.

Not shown yet, and not to be until they are true: the "Isolated" mark and the line on the
privacy page that pages run in a sandbox. The words before a form is sent a second time
and the cookie switch keep the rule.

## Alternatives rejected

**Leave it to review.** Every one of these is small when it is added, and each has
somebody who would like it.

## Consequences

Some things will work less well out of the box than elsewhere, and the product says so
instead of asking for more. The first is having to sign in again
after closing the window (ADR 054).

## Verification

Somebody who is surprised by what a setting did. In tests: every default of
`px_store::profile::Settings` is its private side, and a switch's words are the same on
and off.
