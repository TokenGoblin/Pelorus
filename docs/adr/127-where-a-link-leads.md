# 127 — Where a link leads is shown

- **Status:** accepted by the implementer
- **Date:** 2026-12-26
- **Phase:** 18, and daily driver, step 19 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 3 (the UI does not move): this comes while the interface is
  not frozen yet, and nothing that is there moves for it. 11 (nothing tricks the reader): what a
  link says and where it goes are two things, and now both can be seen.
- **Dependencies:** none

## Context

A link can say `bank.example` and go somewhere else. The reader learned that when they were there.
All other browsers show the address while the pointer is on a link, and people are told to look at
it. The menu of the second button could copy it, which nobody does first.

## Decision

**While the pointer is on a link, its address is at the bottom of the page**, to the left, or to the
right when the pointer is near there. It looks as in the address bar (ADR 126): the registrable
domain in the color of text and the rest muted, shortened so that this is always there, and said
to be not encrypted where it is not.

**A link that the keyboard came to shows its address too**, for as long as it has the ring.

**The page says what is written in the link, and the window reads it** as it would when the link is
pressed (`FromPage::Leads`). What it leads to by the window's reading is what is shown. A link
that runs a script, or that nothing opens, shows nothing.

It takes no presses, and what is under it can be pressed. It is drawn over the page and under all
panels.

## Alternatives rejected

- **A bar of its own under the page.** It takes room from every page for something that is seen now
  and then.
- **Waiting a moment before it shows.** It is quieter when the pointer goes over many links, and it
  is not there when it is needed. It is small, and has no motion.
- **Showing it in the address bar.** That says where the reader is, and must never say anything
  else.

## Consequences

- A script can still change a link as it is pressed. Then the address bar has the last word.
- A page can draw something that looks like it, in the page. The address bar is what no page can
  draw on.

## Verification

- `where_a_link_leads_is_seen_before` in `px-shell`, with a link in the pointer's way, one that runs
  a script, and the keyboard.
- `where_a_link_leads_gets_out_of_the_way_of_the_pointer` in `px-ui`.
- `px-hostile` says it unasked.
