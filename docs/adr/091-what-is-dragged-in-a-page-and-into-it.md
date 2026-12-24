# ADR 091: What is dragged in a page, and into it

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 13 (what sites need) and daily driver, step 15
- Invariants touched: 1 (no ambient authority) and 11 (nothing that tricks), which it keeps
- Dependencies: none new. `windows-sys` gets the feature `Win32_UI_Shell`.

## Context

Boards of tasks, lists that are put in order by hand and editors use drag and drop of HTML.
Mail, support forms and shops have a box that says "drop your files here", often with no other
way in than the field for files behind it (ADR 077).

Between programs, dragging tells where it goes what is dragged before it is let go of: the
paths of the files are there as soon as the pointer is over the window. A window that passed
that on would tell a page the names of files that are only on their way across it.

## Decision

1. **Within a page the page does it all.** What says `draggable="true"` can be dragged, and
   the page hears of each step. It stays in the page: no other page, tab or program is told
   that something is dragged, and a frame is another page.
2. **Files over a page are a number and kinds.** The window tells the page how many there are,
   of what kind by their ending, and where (`ToPage::Offered`). HTML has it this way too. The
   names stay with the window.
3. **The reader gives them by letting go.** The page says whether it would take them where
   they are (`FromPage::Takes`), and the pointer shows it. Only an answer to files that have
   been let go of counts. Then the window reads them and hands them over as it does those that
   were picked, in the messages of ADR 077 and up to the same size.
4. **It is said who has them,** in the words of the panel for picking: whose page it is, and
   that a photo can say where it was taken. Where a page does not take them, the reader is told
   that it was not given any. Nothing is opened in place of the page.
5. **A field for files takes them by itself,** when the page leaves it to us. One for a single
   file does not take two.
6. **The window's own parts take nothing.** Files that are let go of on the bar, or on a panel,
   go nowhere.
7. **From the system:** on X11 it is XDND version 5, spoken over our own connection, and only
   `file:` addresses of this machine are read from what is offered. On Windows it is
   `WM_DROPFILES`.

## Alternatives rejected

**Opening a file that a page does not take,** as other browsers do. The page that was there,
with what was typed into it, is gone by a slip of the hand.

**Asking once more before a page gets the files.** Letting go of them on that page is the
asking. What went where is said afterwards.

**`IDropTarget` on Windows.** It says what is held over the window, and `WM_DROPFILES` only what
was let go of. It is an object that the system calls into, which has to be laid out by hand in
`unsafe` code. Pages mark their box a moment later without it, and nothing else is missing.

**Dragging out of a page,** to another program or tab. What a page then gives away, and to whom,
is a decision of its own.

## Consequences

- On Windows a page hears of files only as they are let go of, so a box does not light up.
- Text, links and pictures are not dragged, neither in a page nor into it from outside.
- A program that puts its files elsewhere first (an archive, a mail program) works when it
  offers `text/uri-list`.

## Verification

- `crates/px-shell/tests/picking.rs` (`files_are_brought_from_another_program`): what a page
  hears before and after, fields for one file and for many, a place that takes nothing, a
  folder.
- `crates/px-content/tests/pages.rs`: a hostile process says that it takes what is only held
  over it, and has nothing until it is let go of.
- `crates/px-display/tests/xvfb.rs`: another client of a real X server drags a file here.
- `crates/px-shell/tests/scripts.rs` (`a_card_is_dragged_to_another_list`): within a page.
- The two messages have seeds in `page_vocab`.

This is wrong if a page can learn anything of a file but its kind before it was let go of there.
