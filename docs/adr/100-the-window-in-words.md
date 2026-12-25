# ADR 100: The window in words, for screen readers and voice control on Windows

- **Status:** accepted
- **Date:** 2026-12-24
- **Phase:** daily driver, step 18
- **Invariants touched:** 1 (what a page process may say), 9 (nothing it says names another page),
  11 / ADR 055 (nothing claims what it doesn't do)
- **Dependencies:** none added. `windows-sys` gets four more features in `px-display`:
  `Win32_System_Com`, `Win32_System_Ole`, `Win32_System_Variant` and `Win32_UI_Accessibility`,
  and with them the functions and numbers of UI Automation. It is locked already.

## Context

Pelorus draws its window itself, so to Windows it was one picture. Narrator had nothing to read,
voice access nothing to press, and a magnifier didn't know where the keyboard was. Whoever
needs one of them could not use the browser at all.

The accessibility tree of a page is there (`px-a11y`), made in the page's process. What it lacks is
the way out: from the page to the window, and from the window to Windows, which asks through UI
Automation, by COM.

## Decision

1. **Nothing before somebody asks.** The first request of a program (`WM_GETOBJECT` for UI
   Automation) is when the window begins to say what is in it (`Event::Listened`), and pages are
   asked then (`ToPage::Listen`), those that the reader has before them alone. Windows doesn't say
   who asks, and parts of Windows itself do at times, so it is not a sign of anything, is not
   shown and is not kept. **No site can tell**: no script, header or timing API says that anybody
   listens.
2. **The page says what is in it as a flat list** (`px_ipc::heard`, `FromPage::Heard`): each with a
   key, what it is in, what it is, its words, its state and its place. After the first time only
   what is another is said, at most five times a second, and less often where it takes long.
   What is typed in a password field is not among it, only how many letters there are, as the
   screen shows.
3. **The window puts both together** (`px-shell`, `hearing.rs`): its own tabs, buttons, fields and
   panels (`px_ui::tell`), and in the place of the page what the page said. A page's words can't
   become the window's own: every thing has the number of whose it is, a page's are all inside its
   document, and what it says to be outside of the page area is said to be out of sight. What it
   says is cut and counted (100,000 things, 32 MiB of words, no control characters or marks that
   turn text round), and what is in itself is nowhere.
4. **What such a program does counts as the reader's doing.** It sends "press this", "put this in",
   and it is done as a hand would: where a panel has to be answered first, the panel takes it, and a
   press allows what a press allows. A program that is run by the reader can move their mouse as
   well, so this gives nobody more than they had. A page can't make such a message.
5. **UI Automation is written by hand** (`px-display`, `win32/uia.rs`), as the rest of the window layer
   is (ADR 044): ten interfaces, each a table of functions. It is the second file of the crate that
   has `unsafe`, under the same rule. What can be tried without Windows is in `tree.rs`: what is in
   what, what is at a point, and what has changed.

## Alternatives rejected

**AccessKit.** It does this well, and brings `windows` and `windows-core`, a second binding to the
system beside `windows-sys`, for what is one file here. Its tree would have to be fed from ours just
the same.

**Reading the page in the window's process.** The window doesn't parse what sites send.

**A switch in Settings.** Whoever needs it to read could not read the switch.

## Consequences

- Linux has none of it yet. Its way is AT-SPI over D-Bus, which needs a client for that and its own
  decision (ADR 044). It has come with ADR 101.
- There is no text pattern: a program reads by things, and not by letters, words and lines within
  them, and it is not told where the caret is. No grid pattern either: a table is rows and cells.
- What is in a frame is in the document of the page, after everything else, and not at the frame.
- MSAA programs that never moved to UI Automation get what Windows makes for them out of this.

## Verification

`crates/px-shell/tests/hearing.rs`: what is said, that nothing is before anybody asks, that no
password is, and that using things does what the reader would have it do.
`crates/px-shell/tests/window.rs` on Windows, in CI: a program that uses windows by UI Automation, in
another process, finds the page and the window's buttons, presses, types, ticks, slides, scrolls and
hears of the changes. Unit tests in `tell.rs`, `hearing.rs` and `tree.rs`. `px-hostile` sends lists that
nobody asked for, and the fuzz target `page_vocab` begins from the new messages. Narrator itself is
tried by nobody yet.
