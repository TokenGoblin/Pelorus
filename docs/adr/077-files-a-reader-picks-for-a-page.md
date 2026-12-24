# ADR 077: Files a reader picks for a page

- Status: accepted
- Date: 2026-12-23
- Phase: 13 (what sites need), with forms (ADR 053)
- Invariants touched: none. A content process still opens no file (ADR 057), and what is
  written about the reader's files stays with the window (invariant 11, ADR 055)
- Dependencies: none new

## Context

`<input type=file>` showed a button that did nothing. Reviews with photos, things for sale,
returns and applications all start with one. A page has to be given a file without being
given anything else: not where it was, not what lies beside it, not that somebody looked.

## Decision

1. **The panel is the window's.** It lists folders and files in the window's own process, drawn
   by our own toolkit over the page that asked. It says which site asks (the one in the
   address, or the one of the frame), and what that site will get: what is picked, with its
   name and date. It also says that a photo can hold the place where it was taken, because
   few know, and the page does get that.
2. **A page may ask only after the reader did something in it.** The window counts, not the
   page: a press or a key gives one leave to ask (`Grants::choose`), and it is used up by
   asking. A page behind another tab gets no panel, and one whose tab is left loses it.
3. **The page hears of nothing until files are picked.** It is then given for each its name
   with no folder, the type that the end of its name stands for, when it was changed, and
   what is in it. If the reader picks nothing it hears `cancel`, as the standard has it.
   `input.value` is `C:\fakepath\` and the name, for the same reason that the standard gives.
4. **Files are read by `px-store`** (`files.rs`), on a thread, so that a folder on a slow disk
   does not hold the window up. Only what was picked is read, once, and no more than
   200 MiB for one question. What a system hides is not listed.
5. **What is sent comes back in pieces.** A message between our processes is at most a few
   megabytes. A form or a request that is larger is said in several (`FromPage::Sends`), and
   the window puts them together, to 60 MiB. One that is more is not sent at all, and
   the reader is told so.
6. **A script has the files as files**: `input.files`, `FormData`, `DataTransfer`, reading them,
   putting them in a field, and `showPicker()`. Without a script a form sends them as
   `multipart/form-data`.

## Alternatives rejected

- *The system's own panel.* On Linux that is a service or a toolkit, on Windows a component
  that loads whatever other programs have added to it, into the process that has the
  reader's profile. It would also need a new dependency or new `unsafe`.
- *Giving the page the file to open itself.* It would need a door in the sandbox for each
  system, and a page that is taken over would have it for as long as it lives.
- *Taking the place out of photos at once.* The privacy rule would like it, but it changes
  what the reader sends, and some send photos for the place. The panel says it instead. It
  is a question for the owner of the project.
- *Remembering the last folder between windows.* It would be a note about the reader that
  nobody asked for. It is remembered until the window closes.

## Consequences

- A page holds what it was given in memory until it goes.
- The type comes from the name alone, as elsewhere. A wrong ending gives a wrong type.
- What is not there: folders as a whole (`webkitdirectory`), pictures of the pictures in the
  list, and pasting one. They are in the backlog. Dragging files onto a page came with ADR 091.

## Verification

- `crates/px-shell/tests/picking.rs`: a form and a script with files of 5 MiB, what is
  listed, what a page is told and when, cancelling, a page that asks by itself, a tab that
  is left.
- `crates/px-content`: a page process that asks without a press, and one that never ends
  what it sends.
- `crates/px-ui/src/picker.rs`, `crates/px-store/src/files.rs`: the panel and the folder.
