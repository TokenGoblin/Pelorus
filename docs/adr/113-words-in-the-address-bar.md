# 113 — Words in the address bar

- **Status:** accepted by the implementer; it follows ADR 054, 055 and 112
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 5 (silence): nothing is sent while something is typed,
  and nothing after that until the reader says to whom. 11: nobody is the default, what it costs
  is said, and a choice is kept only for who asks for that.
- **Dependencies:** none

## Context

What was typed and was no address was refused, with a line that searching was not there yet. Every
other browser sends it to a search service. Which one is worth a great deal of money to that
service, and is mostly the answer to who pays the browser's maker and not to what its reader
wants. It was put off as something for the owner to say.

It need not be said by anybody but the reader.

## Decision

**A page asks who is to be asked.** It says that the words are no address, lists seven services
by the alphabet, and says that whoever is picked sees the words and where the reader connects
from, and that nothing has been sent. Each is a link to that service's own search page. The page
is a place in the tab's history, so that Back leads where the reader was, and from the results to
the list.

**A switch, "Always ask the same search service", that is off.** With it the one that is picked
next is asked from then on without a question. Turning it off forgets which one it was. A window
that keeps nothing asks each time.

The seven are those that answer at an address with the words in it, to somebody without an
account, and are known in English. Nobody pays to be there, and the page says so. If that is ever
to change, this decision has to go first.

The address bar says "Search or enter an address" again, which ADR 055 took away while it was not
so.

## Alternatives rejected

**A default, which can be changed.** Most never change it, so it is a choice made for them, in
favour of whoever we picked.

**Asking once, at the first start.** An onboarding by another name (invariant 5), before the
reader has any reason to think about it.

**Suggestions from the service while words are typed.** They send every letter, those of
addresses and of what was thought better of included.

**A name before the words, as in `w bicycle`.** It can come with this and does not replace it: it
helps whoever knows it.

## Consequences

One word without a dot is words, also when it is the name of a computer at home. `nas/` with a
slash after it, and `http://nas`, are addresses as before.

What a service does with its address is its own. If one moves, its link leads nowhere until this
is changed.

## Verification

`crates/px-shell/tests/places.rs`: `words_go_to_who_the_reader_picks`, with what is asked for
until somebody was picked, which is nothing. `crates/px-shell/src/search.rs`.
