# ADR 104: The window says when a page is not encrypted, and asks before a form is not

**Status:** accepted
**Date:** 2026-12-25
**Phase:** daily driver, steps 1 and 7
**Invariants touched:** 3 (the interface does not move), 5 (silence by default), 11 (nothing tricks the reader, ADR 055)
**Dependencies:** none

## Context

The address bar left the scheme out, so a page that came over `http` looked like one that came over
`https`. Whoever runs a network on the way can read such a page, change it, and read what is typed
into it. And a page that came encrypted could send its form to an address that is not, with nothing
to show for it: it is not mixed content, as a form navigates.

By ADR 055 a page is not shown as something that it is not.

## Decision

- The address of a page that did not come encrypted has the words "Not encrypted" before it, in the
  muted color, as long as it is shown. They are not part of the address and are gone when it is
  edited. A program that reads the window for the reader says them too. An encrypted page has no
  mark: that is what a reader may expect.
- A page of this computer (`localhost`, `127.0.0.0/8`, `[::1]`) has none: nothing leaves it.
- When a form of an `https` page goes to such an address, the window asks first, whoever sent the
  form, and says to which host. "Don't send" is where Escape leads and doing nothing sends nothing.
  What was entered stays. It is the panel that ADR 090 asks with, in the window's words.
- It is not asked of a host that is on the list of those that are never spoken to in the open: its
  form goes out encrypted, whatever the page says.
- It is asked each time. There is no switch for it and nothing is remembered.
- A form of a page that is itself not encrypted is not asked about: that has been said all along.

## Alternatives rejected

- *A padlock for `https`.* It has been taken for "this site is honest", which it does not say.
- *A page in place of every `http` one that asks whether to go on.* There are too many old and
  harmless ones: it would be pressed away, and the question that matters with it.
- *Red.* The interface is not loud, and an old page of recipes is no emergency.

## Consequences

- The interface has one more thing to show, in a place that was already for the address. No part of
  it moves, and no earlier baseline changed.
- Some old shops still have forms like that, and their readers get a question that they did not get
  elsewhere.

## Verification

- `crates/px-shell/tests/forms.rs`: `a_form_is_not_sent_unencrypted_without_asking`.
- `crates/px-shell/src/nav.rs`: `an_address_says_when_it_is_not_encrypted`.
- `crates/px-ui/tests/baselines.rs`: the scene `chrome-light-plain`.
