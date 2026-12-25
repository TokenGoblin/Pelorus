# 106 — Bookmarks from another browser, and for one

- **Status:** accepted by the implementer; it follows ADR 055 and 056. ADR 116 keeps the
  folders
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** 3 (the UI does not move): two buttons under the list of bookmarks,
  where the history has one. 11 (ADR 055): what is lost on the way is said before a file is
  picked, and one press undoes it.
- **Dependencies:** none

## Context

Whoever comes from another browser has bookmarks there, often hundreds, and nobody makes
those again one by one. The other way round, a list that cannot be taken along is a reason
not to begin one. All large browsers write and read the same file for this: a page of links
in the form that one of them began in the nineties.

## Decision

**"Bring in from a file"** is under the list of bookmarks. It opens the window's own panel
for picking files (ADR 077), in the downloads folder at first, with pages listed. The file is
read once and left as it is. Nothing goes looking for the profiles of other browsers on the
computer: the reader says which file.

**What is taken** is each link with an `http` or `https` address and its name. Little programs
(`javascript:`), a browser's own lists and the like are nothing to go to here. An address that
is there already stays with the name that the reader gave it. What comes goes below what was
there, in the order of the file. The panel then says how many are new, how many were known
and how many were left out.

**Folders are not kept**, because the list has none. The panel says so before a file is
picked.

**"Take them out again"** stands where the button was until something else is done with the
bookmarks or the window is closed, and has the list as it was before.

**"Save to a file"** writes such a page to the downloads folder and shows it there. It holds
the same as the browser's own file and is not encrypted, as every browser reads it.

**The reader for it** (`px_store::places`) knows links, attributes and a few references, and
nothing else of HTML. It goes over the file once, takes nothing on trust, and has no more
than 10,000 bookmarks in the end, like the list. The whole HTML parser stays out of the
process that owns the window.

## Alternatives rejected

- **Read the other browser's profile.** Its files are in forms that change, some are locked
  while it runs, and a new browser that looks through the profile of the old one is what this
  one promises not to be.
- **Folders.** They are to come with an order of the reader's own (`docs/backlog.md`). Putting
  the names of folders before those of bookmarks would change what the reader wrote.
- **Give new ones the names from the file when an address is known.** The later name is not
  the better one, and the reader could not get theirs back but by undoing it all.

## Consequences

A file with thousands of links makes a list of thousands, which the address bar searches as
one types. Undoing is for the last file only.

## Verification

`crates/px-store/src/places.rs` (what a file gives, cut at every letter too; that what is
written is read again), `crates/px-ui/src/places.rs` (the buttons, by pointer and keyboard),
`crates/px-shell/tests/places.rs` (from the panel to the file on the disk, undone, and out
again).
