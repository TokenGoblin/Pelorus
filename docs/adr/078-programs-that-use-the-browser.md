# ADR 078: Programs that use the browser

- Status: accepted
- Date: 2026-12-24
- Phase: 21 (MCP, build-spec §7)
- Invariants touched: 3, the chrome's layout (one button, there only while the switch is on);
  2, partitioning (tabs of programs are a partition of their own); 11 and ADR 055 (off, says
  what it costs, never asks again after a no). None is loosened
- Dependencies: none new. `windows-sys` in `px-sandbox` gets the features for named pipes

## Context

An AI assistant, or a script, can do more for somebody if it can use their browser. The usual
ways to allow that are a debugging port that every program and some web pages can reach, or an
extension that can do everything everywhere. Build-spec §7 asks for one that is off until it is
turned on, that reaches nothing by itself, and that the reader allows piece by piece.

## Decision

1. **Off means that nothing is there.** The switch is in Settings, off, and says what it costs.
   While it is off there is no process, no socket and no pipe. Turning it off ends the process,
   hangs up on whoever is connected and forgets what they were allowed. The code is behind the
   feature `mcp` of `px-shell`: a build without it has none.
2. **Three parts, and only one of them reads what a program says.** A program starts
   `px-connect`, which passes bytes and knows nothing. It connects to an end that only this
   user can open: a socket with mode 0600 in a directory of its own under `XDG_RUNTIME_DIR`, or
   a named pipe whose access list has this user and nobody else, which refuses other computers.
   The window holds that end and hands the bytes, unread, to `px-mcp`, a process shut in as
   `px-net` is. It speaks the protocol (JSON-RPC by the line, written here, like every format we
   read) and asks the window with typed messages. It has no file, no socket and no say.
3. **The window decides, by kind of thing, program and place** (`px_broker::grants`). Seeing
   the tabs and opening tabs of its own are allowed for as long as a program is connected.
   Reading, pictures, and going elsewhere are for one tab and the site that is in it. Pressing
   and typing are too, and end after 15 minutes. Running a script is asked about each time, with
   the script in the question, in the program's own tabs too. A no is remembered as long as a yes.
   When the process or the program is gone, so is all of it.
4. **The question is the window's own** (`px_ui::asking`), over the page. It names the
   program by what it calls itself, between quotation marks and saying that it does, and the
   site. It says what a yes gives away. The two answers look alike and "Don't allow" is first.
   It takes no keys when it appears, and no press for the first moment, so that nobody answers
   it who was doing something else. F6 goes to it. It is not in the way of the page.
5. **Tabs of its own are apart.** They have cookies, storage, a cache and connections that no
   other tab has, in memory only, and what they open is apart too. They come behind the
   reader's, with a plug in front of the title, and are not in the history. There a program can
   do everything but run scripts without asking again.
6. **What no yes gives:** addresses other than `http` and `https`; pages of ours and files,
   which are not even named in the list of tabs; the clipboard; the panel for files; saving
   anything, by whatever way, in a tab where the program was the last to act; cookies and stored
   data as such. What is typed in a password field is not said, only that there is something.
7. **A page is said as a screen reader has it** (`px_page::tell`, `px-a11y`): roles, names and
   states, with a number before what can be used. It goes to the program between marks that are
   not in it, after a sentence that says that it is not from the reader. Nothing in it is
   changed: what protects the reader is what they allow.
8. **Everything asked for is noted** in `programs.log` in the profile: when, who, what, on which
   site, and whether it was done. The window writes it, the reader can read it, nothing here
   does. It holds sites and not whole addresses, and is a mebibyte at most, and one before that.

## Alternatives rejected

- *A port on this computer.* Pages can reach it, and so can other users.
- *Letting the program that connects be recognised.* On neither system can a program say
  truthfully who it is: anything that this user runs can start or alter any other. The question
  says "calls itself" for that reason.
- *Remembering a yes for the next time.* It would be a standing right that nobody sees.
- *Giving the page's markup.* It is long, and holds what the reader does not see.
- *Leaving out instructions that a page has for the program.* It cannot be done reliably, and
  would be a promise.
- *The other direction, a browser that uses the tools of others (build-spec §7.2).* Nothing here
  would call them. It is in the backlog.

## Consequences

- A program that is allowed to use a tab where the reader is signed in can do there what they
  can: the question says so. An allowed program may pass on what it reads; that is said too.
- The reader can use a program's tab and sign in there, and the program then has that. The plug
  says whose it is.
- A program's own tab can go to addresses on this computer and at home. So can the program
  without a browser, but one that follows what a page tells it may be led there. The site it goes
  to does not get the reader's cookies.
- Nothing can be saved from a program's own tab, by the reader either.
- What is in frames is not read, though it is in pictures and can be pressed by its place.
- One that keeps no profile has no switch. (Of several windows one has the door: ADR 121.)
- On Linux a session without `XDG_RUNTIME_DIR` has no place that is this user's alone, so nobody
  can connect, and Settings says that it could not be started.

## Verification

- `crates/px-mcp/tests/whole.rs`: `px-connect`, the end, the real process and the window's side;
  nothing to connect to before and after; one window at a time.
- `crates/px-shell/tests/programs.rs`: nothing happens before a yes; for each kind of thing,
  site, tab and program; no cookies of the reader's; files, our pages and downloads under every
  yes; the log; the switch.
- `crates/px-broker/src/{grants,guests}.rs`, `crates/px-sandbox/src/local.rs` (rights of the
  socket and the pipe), `crates/px-ui/src/{asking,chrome}.rs`, `crates/px-page/src/tell.rs`.
- `px-hostile` answers a program that did not ask. Fuzz targets `mcp_talk` and `mcp_vocab`.
