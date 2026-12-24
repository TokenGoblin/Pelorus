# ADR 096: A page keeps the pictures it needs

- **Status:** accepted
- **Date:** 2026-12-24
- **Phase:** daily driver, step 15
- **Invariants touched:** none
- **Dependencies:** none added

## Context

A list that goes on for as long as the reader scrolls is what shops, picture pages and feeds are
today. A page could have 1024 pictures and its scripts 1024 more, counted from when it was
opened. After those no picture came any more. And each one that had come was kept until the page
was closed, up to 512 MiB of pixels. After those no picture came either.

What hides or replaces the rows of such a list is the site's business, and many do. Then nothing
shows their pictures any more. Others leave all rows in the page.

## Decision

1. **What nothing shows any more goes.** At 1024 pictures or 256 MiB of pixels it is looked which
  pictures an element or a stylesheet of the page names. Elements that a script only holds count
  as well. The others go, and may be asked for again. The limits are for what is there at once.
2. **Of what is far away little is kept.** If there are more than 256 MiB still, pictures that are
  more than three heights of the window away are kept at 4096 pixels or fewer, with the size they
  have. When they are less than one height away they are asked for again, as pictures that may
  wait are, and most come from the cache. Until then the small one is shown.
3. **Not in a page without scripts.** Its server would get to know how far it has been read,
  which is why there `loading=lazy` does nothing (HTML has the same rule).
4. **Not what cannot come again:** what a script made an address for (`blob:`), and what a
  stylesheet shows, which is not looked for in the page.
5. **It is not looked again at once,** but when there are 256 pictures or 32 MiB more.

## Alternatives rejected

**Keeping the bytes that came and decoding them again.** That is a second cache beside the one
in the network process, which already has them.

**Throwing far pictures away altogether.** A quick reader would see holes where there was a
picture before.

## Consequences

- A page may have any number of pictures one after the other.
- A site that forbids keeping its pictures is asked for them again.
- A script that draws a picture that is far away on a canvas gets the small one. So does a page
  that is put on paper.
- What a script gives an address while the page is read is asked for before the page is said to
  be whole, and it is told once that it came. It was told twice if the picture was inside its
  address.
- Drawing on a canvas that is in no page has nothing laid out anew.

## Verification

- `crates/px-page/tests/pictures.rs`: 4500 pictures one after the other; 288 MiB of them below
  each other, of which those far away are small and those in sight are not, wherever the reader
  goes; and what is told, once and in order.

This is wrong if a picture in sight stays coarse, or if one that is needed is let go of.
