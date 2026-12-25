# ADR 102: Input methods on Linux, by the door that IBus has for programs in a sandbox

- **Status:** accepted
- **Date:** 2026-12-25
- **Phase:** daily driver, step 18
- **Invariants touched:** 1 (the window's process reads what an input method sends), ADR 055 (what is
  typed where nobody is to see it goes to nobody)
- **Dependencies:** none. The D-Bus client is that of ADR 101.

## Context

Whoever writes Chinese, Japanese, Korean or Vietnamese types with an input method: another program,
which makes one letter of several keys and shows what there is to choose from. Windows had it
(ADR 036, 044). On Linux nothing in the window knew of any, so those languages could not be typed.

## Decision

1. **IBus, by its portal** (`org.freedesktop.portal.IBus` on the session's bus). It is what IBus has for
   programs in a sandbox: a context of one's own, keys in, text out. Fcitx answers to the same name.
   The other way, a bus of its own whose address is in a file in the reader's folder, gives more than
   is needed. XIM is what both had before and tells less.
2. **None is started.** The window asks whether one runs, and hears when one comes or goes.
3. **It has each key first, while something is typed in**, and says whether it takes it. The window
   doesn't wait: it keeps the keys, in order, until each has its answer. One that is not answered
   within 0.8 seconds is typed as it is, and those after it too, until something else is typed in:
   what was typed is never lost, whatever becomes of the input method.
4. **What is composed is shown in the page**, as on Windows (`Event::Preedit`), and the input method shows
   its list next to where that is.
5. **Not where nobody is to see it.** In a password field no input method is asked, here and on Windows:
   some learn from what is typed. The page says that there is no place to compose
   (`FromPage::Typing`), as for a field that can't be changed.

## Consequences

- What the input method would take from around the caret (`SurroundingText`) it is not told, so that
  one that corrects words that are already there can't.
- A page hears of a key only once the input method doesn't take it. Others are told of a key called
  `Process`.
- The Compose key works with an input method, which knows it, and not without.

## Verification

`crates/px-display/tests/bus.rs`, with an input method that is made in the test: what is composed,
typed and in what order, one that says nothing, one that goes in the middle, one that comes while the
window is open, and that it is not asked where it is not to be. The fuzz target `bus_message` reads
anything as if an input method had said it. IBus and Fcitx themselves have not been tried: neither
is on the machine that this is written on.
