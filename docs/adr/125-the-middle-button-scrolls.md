# 125 — The middle button scrolls

- **Status:** accepted by the implementer
- **Date:** 2026-12-25
- **Phase:** daily driver, step 19 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 9 (authority comes from the channel): a page that says it
  can go on is heard once for each press of the button in it, and not at all otherwise.
- **Dependencies:** none

## Context

Readers on Windows press the middle button in a page and move the mouse to read on. ADR 086 gave
the button links and nothing else. On Linux it pastes what is selected, and browsers there leave
this off.

## Decision

**On Windows, the middle button where there is no link has the page go on by itself**, towards the
pointer and the faster the further that is from where it was pressed. Within 12 px of there it
stands still. Pressed and let go, it goes on until the reader presses anything: the press that ends
it does nothing else. Held down and moved, it ends when it is let go.

- **The page says whether it is for this** (`FromPage::Adrift`): it knows of links, of what can
  be scrolled, and of scripts that keep the button to themselves by taking `mousedown` or
  `auxclick`. The window begins only when the reader has just pressed there and nothing is
  opened by it.
- **The window has the time** and says how far (`Input::Drift`). Nothing the page does can keep it
  going: another tab, another page, a key, a press or the wheel ends it.
- **Scripts hear of no wheel**, since there was none; they see the page scroll. What was under the
  pointer when it began is what goes on, whatever comes to be there meanwhile.
- The pointer is the one for moving. Nothing is drawn in the page.

## Alternatives rejected

- **Saying it as turns of the wheel.** Sliders that go by the wheel would run off with the page.
- **On Linux as well.** There the button means something else, and a page that begins to move when
  someone pastes is a page that broke.

## Consequences

- One message each way more, and a page process that says it out of turn is not heard
  (`px-hostile`).

## Verification

`the_middle_button_has_a_page_go_on_by_itself` and `drift.rs` in px-shell, and
`a_page_that_goes_on_by_itself_goes_on_with_what_was_pressed` in its `tests/reading.rs`.
