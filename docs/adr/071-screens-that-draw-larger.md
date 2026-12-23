# 071 — Screens that draw larger: sharp, and not told to pages

- **Status:** accepted by the implementer
- **Date:** 2026-12-23
- **Phase:** daily driver, step 18
- **Invariants touched:** none changes. Invariant 11 (privacy by default, its cost said) decides
  what a page is told.
- **Dependencies:** none

## Context

Most laptops with Windows are set to 125% or 150%, and many screens to 200%. The window took
the system's scale as a whole number and drew text with it, and everything else with the
pixels it had been given for one to one: at 125% and 150% that was text of one size in a
window of another. The page was drawn for one to one and shown that small.

## Decision

**One number, in 96ths** (`px_ui::geom::Scale`), from one to one up to four to one. On Windows
it is the monitor's DPI and changes as the window goes to another monitor; on Linux it is
`Xft.dpi`, which is where desktops with X11 say it, read as the window opens.

**The window is laid out in logical pixels and painted in those of the screen.** Edges are
rounded one by one, so two things that touch still do. A line is never thicker than it should
be and never gone, and it is as thick wherever it is.

**A page is laid out in the pixels of the screen, by the zoom that was there already.** At 150%
a page at 100% has a zoom of 150. Letters are shaped at the size at which they are drawn, and
an SVG picture is rendered at it. What we draw ourselves inside a page (ticks, menus,
scrollbars, what is wrong with a form) follows the zoom that its element has, `px_css`'s
`Zoom`, as the lengths of the page do. Scrollbars do not get thinner on a page made small.

**A page is not told.** `devicePixelRatio` is 1, `resolution` is one to one, positions of the
pointer are whole CSS pixels, and `srcset` is asked for the picture meant for one to one. The
sizes that a page sees are those it would see on any screen.

## Alternatives rejected

- **Drawing at one to one and enlarging the picture.** Little work, and text that is never
  sharp.
- **Telling the page the truth.** With the size of the window it is one of the better ways to
  tell readers apart, and a page needs it for two things: to pick a picture, which costs
  sharpness, and to draw a canvas, which costs the same. Neither is worth telling every site.
- **Asking for the larger picture without telling scripts.** The request is what tells the
  server.

## Consequences

- Photos and canvases are enlarged on such a screen: they look as they do on an ordinary one,
  not as sharp as in a browser that says what it has. This is the price, and
  `docs/roadmap-to-daily-driver.md` says so.
- A script that measures can still find out. A border of one pixel is whole pixels of the
  screen, so at 150% it is two thirds of a CSS pixel wide, and widths of text differ in the
  hundredths. Rounding what is measured would break pages that add widths up. It takes a
  script that sets out to do it; nothing is handed over.
- One zoom stands for both, so scrollbars grow with a page that the reader enlarges.
- On Linux a change of the scale while the window is open is not seen.
- A layout costs as before; a picture of the page at 150% has 2.25 times the pixels to paint.

## Verification

`px-shell/tests/scale.rs`: at 125, 150, 175, 200 and 300% the window's picture has the pixels
of the screen, a box has sharp edges where it should, a script finds the same `innerWidth`,
`devicePixelRatio` and positions as at 100%, and clicks, the wheel, menus and scrollbars act
where they are seen. `px-ui`: lines are whole pixels at every scale. `px-display`: what the two
systems say is read as it should be, and slow turns of a wheel add up.
