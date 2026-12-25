# 118 — Back and Forward go through what was in the frames

- **Status:** accepted by the implementer; it changes ADR 065
- **Date:** 2026-12-25
- **Phase:** daily driver, step 14 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none. 3: the buttons are where they were, and what they do in a page
  with frames is what readers know from elsewhere.
- **Dependencies:** none

## Context

A link pressed in a frame changed the frame, and Back then left the whole page. That is wrong
for the pages of routers and switches, which are nothing but frames, and for help and booking
pages that a site has in one.

## Decision

**A place in the history of a tab says where the frames of its page were,** of those that have
been somewhere else than at first. When the reader has something else put in a frame and it has
come, there is a new place for it. Back and Forward to a place of the same page have each frame
that is elsewhere load what it had there. The page around it hears nothing of it and stays as
it is.

**A frame that goes on by itself makes no place.** Whoever presses Back wants to be where they
were, and an advertisement that has changed six times is not that. Other browsers count some of
those, and readers press Back six times.

**A page in a frame that calls `history.back()`** goes back as far as the frames of the page
have been, and never takes the reader to another page. Elsewhere it may.

**What cannot be had again makes no place either:** the answer to a form, since it would have
to be sent once more, and what was written into the page around it (`srcdoc`).

**A frame that is gone takes its places with it,** so that Back never does nothing.

## Alternatives rejected

**Keep the pages of frames as they were,** as whole pages are kept. Each may be a process of its
own, and a page of links in frames would soon have dozens.

**Count every change, as the standard has it.** Then a page can hold a reader with a frame that
changes by itself.

## Consequences

What was typed or scrolled in a frame is gone after coming back to it. A page that loads again
has its frames as at first.

## Verification

`crates/px-shell/tests/frames.rs`, `going_back_goes_back_in_a_frame`: by the window and by the
page in the frame, on to another page and back, beside a frame that goes on by itself, and after
a frame was taken out.
