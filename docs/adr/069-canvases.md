# 069 — Canvases: drawn in fixed point, in fonts that are the same everywhere, and not read when they hold another site's picture

- **Status:** accepted by the implementer.
- **Date:** 2026-12-23
- **Phase:** 15 (media), and daily driver (`docs/roadmap-to-daily-driver.md`, step 15)
- **Invariants touched:** none. It keeps to invariant 2 (nothing goes from one site to another) and to ADR 055 (private by default, and nothing claims what it doesn't do).
- **Dependencies:** none. ADR 051 has the rasterizer it draws with.

## Context

Charts, maps, animated pictures, tools that show a product in a chosen colour and pads for
signatures draw on a `<canvas>`. Without it they stay empty, and some pages throw.

A page can read back what it drew. That has been the best known way to tell computers apart
without keeping anything on them: the same words come out a little different with another
graphics card, another way to smooth letters or another set of fonts. The threat model has a
cross-site tracker that does this (ADR 001, 4), and `docs/build-spec.md` leaves the answer to
phase 19. It costs less to have no such difference than to hide one later.

A canvas can also be drawn on with a picture of another site, which the reader may be signed
in to. The page may show it. It may not see what is in it.

## Decision

1. `getContext('2d')` gives the 2D context of the HTML standard, and any other kind of
   context `null`, which is what a page expects of a browser that has none.
2. What a script sets is kept in `px-script` (`dom/canvas.rs`), in floating point as the
   standard has it. Each drawing is handed to the page (`px_page::boards`), rounded to
   Q16.16 and drawn by `px_paint::board` with the integer rasterizer that draws SVG. No
   graphics card has a part in it, so the same calls make the same bytes on every computer.
3. Words are drawn in the page's own web fonts and the bundled ones, never in the fonts that
   are installed. A character that none of those has is drawn in an installed font that has
   it, or a page in another script would be full of boxes. From then on the canvas, and every
   canvas it is drawn on, reads back as clear pixels.
4. A canvas that a picture of another origin was drawn on cannot be read
   (`SecurityError`). The network process says whose a picture is, from the address that it
   was at in the end and not the one that was asked for. A picture written into its address
   (`data:`) is the page's own. One that another site lets everybody read
   (`Access-Control-Allow-Origin`) still counts as that site's.
5. All canvases of a page have 256 MiB of pixels between them and one has at most 16 Mpx.
   One past that has no pixels, and drawing on it does nothing.
6. Drawing on a canvas swaps its picture in what is laid out already. The page is laid out
   again only when the canvas has another size.
7. `toDataURL` and `toBlob` make PNG, or JPEG when that is asked for (since ADR 094), and
   PNG for any other type, as the standard has it for one that a browser cannot make.

## Alternatives rejected

* **Noise on what is read back.** It breaks pages that work with pixels, and a page that
  draws the same thing twice finds the noise.
* **Asking the reader.** They would be asked about a word that says nothing to them, on
  pages that mean no harm, and learn to say yes.
* **Words in the installed fonts, and nothing to read back.** A page could then save no
  chart as a picture, for the sake of a font.
* **Drawing with the graphics card.** Faster for large scenes, different on every one, and
  the process of a page has no way to it.

## Consequences

* Words on a canvas are in Noto Sans where a page asks for a font that is only installed.
  They can look other than the words beside the canvas.
* A chart in, say, Chinese is shown and is saved as an empty picture. Phase 19 may let the
  reader allow it for a site.
* How wide a word is in the page itself (`offsetWidth`) still depends on the installed
  fonts. That is the font policy of phase 19, and this does not claim otherwise.
* There is no `filter`, no `bitmaprenderer` and no WebGL. A page finds that they are missing.
* An `OffscreenCanvas` is a canvas that nothing can put into a page, and an `ImageBitmap` is
  the picture alone. Both keep to all of the above, in a worker too: a picture of another site
  stays one, and cannot leave the page that has it.
* A tool that works on another site's pictures with their leave (point 4) is refused until
  pictures are asked for with `crossorigin`.

## Verification

`crates/px-paint/src/board.rs` has the drawing against numbers worked out by hand;
`crates/px-script/tests/canvas.rs` what a script sets, reads and is refused;
`crates/px-layout/tests/words.rs` that installed fonts have no part in words;
`crates/px-shell/tests/scripts.rs` the pixels in the window, and a picture of another site
that a page's own address leads to; `px_page::boards` that no number a script can give stops
the process. Wrong if two computers ever make different bytes of the same page, or if the
charts of real shops need what is missing.
