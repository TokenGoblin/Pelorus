# 139 — What is turned in space

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 19 (the long tail of CSS)
- **Invariants touched:** none
- **Dependencies:** none new

## Context

Shops turn things: a card that flips over to its details, a tile that tilts under the pointer, a
slider whose photos go around like the sides of a cube. `transform` was flat. What is turned away
from the reader was made narrower, and that was all: `perspective` did nothing, and of
`transform-style: preserve-3d` only whose back is in front was known. A cube showed nothing at all
when it had turned a quarter, because the box that holds its sides is then seen from its edge.

## Decision

1. **Where a box goes is a `px_layout::turn::Turn`, which now has two more parts:** how far the
   point goes that it is counted from, and how much further away each place is for being right of
   it and below it. A point is divided by that. In integers, like all of layout and paint. A click,
   `getBoundingClientRect` and the drawing go by the same one, there and back.
2. **`px_css::space` makes it, in the one crate that has floats.** It goes from a box up to those
   around it: the box's own transform with its depth, the `perspective` of the box around it, and
   that box's own transform if they share a space, and so on, up to 32 of them.
3. **Layout stays as it was.** It moves a box by how far its transform does, and the other two parts
   count from where it is then.
4. **A box that shares the space of the one it is in is not drawn on that,** but on what the
   outermost of them is drawn on. The display list closes the turn of the outer box for it, and
   opens that again after.
5. **Such boxes are drawn from the one that is furthest away to the nearest,** by where their middles
   are. Those that lie as the box around them does go by how far before it they are, so that what is
   on a tilted card stays in the order of the document. Those behind it come before its background.
6. **What is seen from its edge is not there, but what is in its space may be.**
7. `preserve-3d` makes a stacking context, and holds what is placed in it. What needs a box as one
   picture (`overflow`, `opacity`, a filter, a mask) leaves what is in it flat.
8. **A place behind the reader is cut off** before anything is divided, and one picture of a turned
   box has no more than 2^23 pixels, as before.

Along with it: `z-index` counts for a box that is a stacking context for another reason only if it is
placed or an item of a flex box or a grid; and `transform-origin` and `transform-box` are heard as
attributes in an `<svg>`, the latter with the line around a shape.

## Alternatives rejected

**Cutting boxes where they go through each other** (css-transforms-2, section 6.2 has it as an
example of how). It needs a tree of cut pieces for each space, and each piece drawn by itself, for
what is hardly ever on a page.

**Drawing each box by the graphics card.** The software drawing is what is always there (ADR 034),
and has to do it in any case.

## Consequences

A page that asks for depth costs one more picture for each box that has it. One that does not costs
what it did: a turn without the two parts takes the way it took.

## Verification

- `crates/px-layout/src/turn.rs`: there and back, what is cut off, the largest numbers there are.
- `crates/px-paint/tests/depth.rs`: sizes, an open door, the sides of a cube from four sides, a click,
  hostile numbers.
- `tests/render/pages/depth.html`.
- The shared web tests for transforms: 48 more of 723 look as they should, and none less, before those
  for `transform-origin` in an `<svg>`, which are 80 more.
