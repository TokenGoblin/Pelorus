# 134 — The window of an empty frame is that of whatever comes into it

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 14 (frames and windows)
- **Invariants touched:** none
- **Dependencies:** none new

## Context

A page makes a frame, puts it in, takes hold of its window and then says what is to come into it:

```js
const f = document.createElement('iframe'); document.body.append(f);
const w = f.contentWindow; f.src = 'https://pay.example/fields';
```

Libraries that shops load for paying and for "sign in with" do it in this order, and send messages
to `w` for as long as the page is there. By the standard a window is of the frame and not of the
page in it (HTML, "the WindowProxy exotic object"). Here `w` was the global object of the empty
page (ADR 093), and with that page it was gone: every message to it was a `TypeError`.

## Decision

1. **Whoever takes the window of a frame with nothing in it gets one that stands for the frame**
   (`FramedWindow`), as for a frame whose page is on its way and for a window that a script
   opened (ADR 130). It leads to the empty page now, and to what comes later as far as the two
   may reach into each other.
2. **What is called on it runs as the page that is in it.** Its keys, what they are and what it is
   from are those of the window there as well.
3. **An empty page whose own scripts have not run says the same of itself:** its
   `document.defaultView` and what its events are about is that window.
4. **A page that asks for its own window by way of the one around it gets its own,** which is how
   some find the frame that they are in.

## Alternatives rejected

**Such a window for every page, its own scripts included,** as the standard has it. Every name that
a script looks up on `window` would go through it, in all pages, and the engine has none.

**The global object of the empty page that is made to lead elsewhere later.** An object cannot
become another one in the engine without a change to that (ADR 070).

## Consequences

- Where scripts of its own were written into an empty frame, what these have for their window and
  what the page around it has are two objects. `===` says so when one is handed to the other.
- The window of a page that came by itself and is left for another is still gone with that page
  for whoever had taken it before.

## Verification

- `crates/px-shell/tests/frames.rs`: `the_window_of_an_empty_frame_is_that_of_what_is_put_into_it`,
  with a page of the same origin and one of another.
- `crates/px-script/tests/kin.rs`.

This is wrong if a page gets by it at something of a page of another origin: what it leads to is
decided anew each time that something is asked of it.
