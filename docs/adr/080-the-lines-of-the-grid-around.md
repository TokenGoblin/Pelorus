# ADR 080: The lines of the grid around

- Status: accepted
- Date: 2026-12-24
- Phase: 7 (grid) and 19 (the long tail of CSS)
- Invariants touched: none
- Dependencies: none

## Context

A shop sets its products in a grid of cards. For the names to start at one height, and the
prices, each card has to have the rows of the grid that it is in (`grid-template-rows:
subgrid`, css-grid-2). ADR 031 left what is newer than css-grid-1 out. Since then all other
browsers have it, and pages have come to use it without a second way. stylo's Servo half does
not even read the word.

## Decision

1. **`subgrid` is laid out**, in either axis or both, with its own gutters, its own names for
   lines and those of the grid around.
2. **What is in the card counts for the rows around it.** For columns it is asked before
   anything is laid out. For rows a card is laid out by itself first, tells what each thing in
   it wants, and is laid out again with the rows it gets, by the way there was for whatever
   gets another height than its own (`relay`). A card that got the rows it had wanted is not.
3. **The word is carried through the cascade as a list of tracks that no page can write**: a
   line with a name of ours and a track of nothing, then the names (`px_css::lacking`). So it
   goes by the rules of that very property, in its shorthands and in `@supports` too, and
   nothing of stylo is changed. Script reads what the page wrote.

## Alternatives rejected

**Copying the cards' tracks after the fact**, by making the rows of all cards as tall as the
tallest. It is right for one row of cards without anything else in the grid, and not with
gutters, borders, or something beside them that spans.

**Patching stylo.** It is one line there, and a copy of the largest dependency to keep.

## Consequences

`Kid` and `Placed` of `px_layout::grid` are not `Copy` any more. Asking a grid that is two
further in is left out, so that there is no walk of any depth: it counts as a whole there.

## Verification

`crates/px-layout/tests/grid.rs`, the part after *The lines of the grid around*, worked out
by hand from css-grid-2; the 59 pairs of WPT's `css-grid/subgrid`, of which those that do not
match are of vertical text, right to left, baselines, or have boxes in one that nobody sees;
and the page `product-cards` of the render suite.
