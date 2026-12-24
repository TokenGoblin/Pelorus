# ADR 092: A button that copies

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 13 (what sites need) and daily driver, step 15
- Invariants touched: 1 (no ambient authority) and 11 (nothing that tricks), which it keeps
- Dependencies: none new

## Context

"Copy code" beside a coupon, "Copy link" beside a product and the button over a piece of code
all do the same: a script puts text on the clipboard. Until now no script could, and such a
button did nothing or said that something went wrong.

Two things are done with this that are no service to anybody. Pages read what is on the
clipboard, which can be a password. And a button that says it copies one thing puts another
there, an address for a payment or a command, which is pasted without being looked at.

## Decision

1. **A page can put text on the clipboard with a press, once for each.** The window counts the
   presses itself, as it does for opening a panel for files, and takes nothing from a page
   that is not in front or is in another page.
2. **The window says what is there now,** whose doing it is, and how many lines there are:
   "shop.example put this on your clipboard: SAVE10". It says so each time, in the place for
   short messages, where nothing has to be pressed.
3. **No page reads it.** `navigator.clipboard.readText()` is always refused. What the reader
   pastes into a page arrives as what is pasted, as before.
4. **What the reader copies is what they selected.** A page is told nothing of it and cannot
   put something else in its place.
5. `navigator.clipboard.writeText()` and `document.execCommand('copy')` are what pages use. The
   second tells the page with a `copy` event, which may give the text. `select()` of a field
   gives it the keyboard, which buttons made that way take for granted.

## Alternatives rejected

**Asking first.** The press is the asking. A panel for each coupon would be pressed away
without being read, and the words come at the moment when they are of use.

**Saying nothing,** as other browsers do. The reader then finds out when they paste.

**Pictures and formatted text.** They cannot be said in a line. They wait for a reason.

## Consequences

A page in a frame cannot copy, not even with `allow="clipboard-write"`. Its button says that
something went wrong, if it was made with care.

## Verification

`crates/px-shell/tests/scripts.rs` (`a_button_copies_and_the_reader_is_told`): both ways, with
and without a press, two copies for one press, and what is said. In
`crates/px-content/tests/pages.rs` a hostile process puts something on the clipboard that nobody
asked for, and it is not there. The message has a seed in `page_vocab`. This is wrong if a page
can ever read the clipboard, or change it without a line that says so.
