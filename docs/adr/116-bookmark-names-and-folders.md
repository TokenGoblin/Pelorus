# 116 — Bookmarks have names of the reader's own, and folders

- **Status:** accepted by the implementer; it changes ADR 056 and 106
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** 3 (the UI does not move): a pencil in each row of the bookmarks,
  before the cross that was there, and a small form in the place of the list while one is
  changed. The panel, its tabs and its buttons stay where they were.
- **Dependencies:** none

## Context

A bookmark went by the title of its page, which is what a site wants to be called and seldom
what the reader would write. The list knew one order, the newest first. That does for twenty
bookmarks and not for the hundreds that come from another browser, where they were in folders,
which were lost on the way.

## Decision

**A pencil in the row**, or F2 on it, opens a form where the list is: a name, a folder, the
folders that there are as buttons, "Cancel" and "Save". Enter saves and Esc goes back to the
list, where the keyboard is on the same bookmark again. A name that is taken out makes the
bookmark go by its address. A folder is a name and nothing else: it is there while a bookmark
is in it, so nobody makes one first or clears an empty one away. A name that differs from that
of a folder only in capitals means that folder.

**The list** shows the bookmarks that are in no folder first, as before, and then folder by
folder by the alphabet, each under a line with its name, like the ages in the history
(ADR 107). In each the newest is first. A new bookmark is in no folder, and so on top.

**Folders within folders** become one with both names, "Bikes / Steel", up to four deep.

**Bringing bookmarks in** (ADR 106) keeps their folders now, except the one that is the other
browser's toolbar and the one for all that were never put anywhere: those are places in that
browser and not something that the reader named. "Save to a file" writes the folders as every
browser reads them.

**On the disk** the folder is a third part of the line, which is left out where there is none.
A file from before reads as it did.

## Alternatives rejected

- **A tree that opens and closes.** It hides what the reader is looking for one press deeper,
  and needs ways to make, move and delete branches. The address bar finds a bookmark by its
  name wherever it is.
- **Dragging rows.** Nothing says that it can be done, and a keyboard cannot do it.
- **A star menu that asks for a name and a folder whenever a page is bookmarked.** One press
  makes one now, and most are never put anywhere.
- **Write in the row itself.** The row is as wide as a title and has no room for a folder.

## Consequences

There is still no order of the reader's own within a folder. A folder cannot be renamed at
once: its bookmarks are moved one by one.

## Verification

`crates/px-store/src/places.rs` (names, folders, their order, the file, and pages of other
browsers with folders in folders), `crates/px-ui/src/chrome.rs` (the form by pointer and by
keyboard, what it asks for, and that Esc changes nothing), `crates/px-shell/tests/places.rs`
(from the form to the file on the disk), `chrome-light-folders` and `chrome-dark-marking` in
`crates/px-ui/tests/baselines`, and the fuzz target `bookmarks`.
