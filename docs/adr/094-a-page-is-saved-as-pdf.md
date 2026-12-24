# ADR 094: A page is put on paper as a PDF file

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 18 (printing, in the build spec's list for `px-ui`) and daily driver, step 14
- Invariants touched: 3 (the UI doesn't move: one row more in the menu), 5 (silence) and
  ADR 055 (nothing tricks), which it keeps
- Dependencies: none new

## Context

Receipts, return labels, tickets and boarding passes are made to be printed. `window.print()`
did nothing, so the button for it on such a page did nothing either, and the reader had no way
to keep a page. The build spec has printing among what `px-ui` does.

A printer is reached through the system: GDI or the print dialog on Windows, CUPS on Linux.
Both take what is drawn, or a PDF file. So whichever way it goes, a page has to be laid out for
sheets first, and a file is what every system can print.

## Decision

1. **The reader gets a file.** "Save as PDF" is a row of the menu, and Ctrl+P. It goes to the
   downloads like any other file, by the same rules for its name, and nothing opens. The words
   say what it does: it saves, and does not print.
2. **A site may have it done when the reader has pressed something in it,** once for each time,
   and the press may have been in a page of its origin around it, since many print a part of
   themselves in a frame that nobody sees. Without one no file is made. If it is the page that
   the reader looks at, a word in the window says that the page wants to be printed and where
   to find that; for a frame of somebody else nothing is said.
3. **The window decides.** A page says `FromPage::Print`; it is put on paper when the window says
   `ToPage::Paper`. A file that nobody asked for (`FromPage::Printed`) goes nowhere.
4. **It is the page at the moment that its script asked.** Many put the bill in the place of the
   page, print, and put the page back in the line after. `beforeprint` and `afterprint` are said
   on either side of it.
5. **The page is laid out anew** for `print` with paper of the size that `@page` says, which is
   Letter with half an inch at the edges if it says nothing (ADR 066). What is wider than the
   paper is made smaller, to 70% at most. What comes in with an animation is there.
6. **Sheets end between lines.** Rows of tables, pictures and what says `break-inside: avoid` stay
   whole if they fit on a sheet, headings stay with what follows, and `break-before`,
   `break-after` and the older `page-break-*` are done. The layout is the one for the screen, cut;
   nothing is laid out twice for two sheets.
7. **Text is text.** It can be searched and copied, letters are drawn as outlines from the fonts
   that the page has, and links to other pages can be followed. What the format has no simple way
   to say (gradients, shadows, filters, blends) is a picture with 192 pixels to the inch.
8. **The file says nothing about the reader.** It has the page's title, and no date, no name of
   a program, a system or a person, and no address other than the links on the page. The same
   page gives the same file.
9. **It is written in the page's process** (`px_paint::pdf`) from integers, like everything that
   is drawn, and is at most as large as what a page may save.

## Alternatives rejected

**The dialog of the system for printing.** It is the next step on Windows and does not take this
one away: it needs the same sheets. On Linux it would be a client for CUPS or a portal over
D-Bus, which waits for a decision of its own (ADR 044).

**A preview in the window.** It is a screen with choices of its own. The file is the preview.

**A picture of each sheet.** Small to write, and nobody could search a receipt.

**The font files in the PDF.** Smaller for long texts, but a font from a site would go on to
whoever gets the file, with tables that nobody has looked at. The letters used are enough.

**A library.** What is needed of the format fits in a few hundred lines, and `flate2` is not
needed for it: `px_paint::png` has the same compression, and `px_paint::jpeg` writes photos.
It does so as well for sites that make a photo smaller before they send it (`toBlob`).

## Consequences

- One row more in the menu, under "Find in page". The chrome itself stays as it is.
- Photos are kept as JPEG, made anew at the size that they are shown at, and lose a little.
- What a page doesn't get on paper yet is in the backlog under "What a page on paper does not
  have yet".

## Verification

- `crates/px-css` `paper`: what `@page` says, and breaks. `crates/px-layout/tests/paper.rs`: where
  sheets end.
- `crates/px-paint` `pdf`: the file is one, letters and links are in it, and nothing else is.
- `crates/px-page` `paper`: sheets, sizes, what is for print, and animations.
- `crates/px-shell/tests/downloads.rs`: a page that puts a label in its place for as long as it is
  printed; one that prints itself without being pressed, which gets no file; a part of a page in
  a frame, with a page of another origin beside it that asks as well.
- `px-hostile` asks to be printed and sends files that nobody wanted.
- Seeds in `page_vocab`: `print`, `paper` and `printed`.

This is wrong if a file appears that the reader did nothing for, if one can tell from it who made
it or when, or if a line of text is cut in two by the end of a sheet.
