# 137 — A window whose page is on its way

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 14 (windows and frames)
- **Invariants touched:** none
- **Dependencies:** none new

## Context

A page that opens a window goes on with it in the next line:

```js
const w = window.open('/receipt/12');
w.order = order; w.onload = () => w.print();
```

ADR 130 has a page there at once only when the window is opened with nothing in it. With an
address there was none until that had come: `w.addEventListener` was not a function, `w.onload`
was nobody's, and `w.document` a `SecurityError`. By the standard there is an empty document of
the opener's origin until then, and the first page of that origin that comes gets the window of
the empty one, with whatever was put on it (HTML, "create and initialize a `Document` object").

Pages that open a window for a stranger also take the way back away: `w.opener = null`. Here that
was a `TypeError` in a strict script, and the stranger was told of its opener.

## Decision

1. **Every window that a script opens has an empty page at once,** as ADR 130 has it for one that
   is opened with nothing. It is there until the window says that something else is.
2. **A page of the same origin goes on from it.** Who listens to the window, its handlers, its name
   and what was added to it are there before the first script of the page that comes. So too for a
   page that comes into a frame whose window was taken before.
3. **When anything else comes, the window process says so** (`ToPage::Left`), and the empty page
   is gone. What the opener finds from then on is what it finds of any stranger.
4. **`w.opener = null` holds for every page that comes into that window later**
   (`FromPage::Apart`), and so does `opener = null` in the page itself. Whoever opened the window
   may still speak to it.

## Alternatives rejected

**To keep what is put on `w` in a list until the page has come.** A script reads it back in the
line after.

**To use the engine of the empty page for the page that comes,** which is how the standard has
it. That one is made with the address, the policy and the store of its page; none of these can be
changed under a script that runs.

## Consequences

- Something of the browser's own that is changed on `w`, like `w.alert = f`, stays with the empty
  page. What is added is taken along.
- A timer that was set with `w.setTimeout` before the page came ends with the empty page.

## Verification

- `crates/px-shell/tests/frames.rs`:
  `what_a_page_puts_on_the_window_that_it_opens_is_there_for_the_page_that_comes`, with a page of
  the same origin, one of another, and both when the opener takes itself away.
- The seeds `left` and `apart` in `page_vocab`; `px-hostile` says `Apart` of windows that it never
  opened.

This is wrong if a page of another origin finds anything that the opener put on the window.
