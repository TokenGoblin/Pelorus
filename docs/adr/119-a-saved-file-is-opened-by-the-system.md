# 119 — A saved file is opened by the system, or shown in its folder

- **Status:** accepted by the implementer; it follows ADR 055 and 056
- **Date:** 2026-12-25
- **Phase:** daily driver, step 8 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** 1 (no ambient authority): the browser starts a program, by the
  reader's own press and for a file that they saved. 3 (the UI does not move): two buttons
  under a file in the downloads panel.
- **Dependencies:** none

## Context

A PDF, a spreadsheet or an archive is saved because the browser does not show it, and then the
reader wants to see it. The panel named the folder, and they had to go and look for it there.

## Decision

**"Open" and "Show in folder"** stand under each file that has been saved, in the panel and
nowhere else. The browser gives the full path to the part of the system that is there for it:
Explorer on Windows, from the folder of the system, and `xdg-open` on Linux. Which program opens
a file is the system's to say. Windows asks first where a file is marked as from the internet,
and every one that is saved here is.

**A file that can run programs has no "Open".** The reader has already said that it may be kept,
and that is another thing than running it. It can be shown in its folder, and what happens there
is between them and the system.

**It is `px_broker::outside`** that does it, which refuses what is no full path or no file. A
page cannot ask for it, and neither can a program that uses the browser (ADR 078): both only
have what they are given, and nobody gives them this. A shell that was not told how to do it
(`Shell::open_saved_files`) shows no buttons, as in every test.

## Alternatives rejected

**Open files of some kinds by themselves once they are here.** That is how a file that nobody
asked for runs a program that somebody has found a hole in.

**A press on the row opens it.** The row is also where one presses to see what it says.

## Consequences

The program that opens a file learns nothing from the browser but the path. On Linux the folder
opens without the file being marked in it.

## Verification

`crates/px-broker/src/outside.rs` (what is refused, and that the path is whole),
`crates/px-ui/src/downloads.rs` (which file has which buttons), `crates/px-shell/tests/downloads.rs`
(from the press to the path, a file that can run programs, and one that is gone), and
`chrome-dark-downloads` in `crates/px-ui/tests/baselines`.
