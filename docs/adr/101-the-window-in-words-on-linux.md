# ADR 101: The window in words on Linux, over a D-Bus client of our own

- **Status:** accepted
- **Date:** 2026-12-25
- **Phase:** daily driver, step 18
- **Invariants touched:** 1 (the window's process reads what others on the reader's bus send), 5
  (nothing is said before somebody asks), 11 / ADR 055 (nothing claims what it doesn't do)
- **Dependencies:** none. ADR 044 (decision 4) settled on one hand-written D-Bus client for the
  whole browser, with an ADR of its own when it comes. This is it.

## Context

ADR 100 put the window into words, for programs that read it to somebody or use it for them, and
gave them to Windows. On Linux such programs (Orca is the one most have) ask through AT-SPI, which
is a set of D-Bus interfaces: each program that can be read is an object on a bus, and so is
everything in its windows. Nothing there could read Pelorus.

## Decision

1. **A D-Bus client in safe Rust, `px-display`'s `bus`.** `wire.rs` is the form of the messages:
   what is written says what types it has, and what is read is checked against its length at
   every step, with a cap on how long a message may be (32 MiB) and how deep values may be in
   each other. `line.rs` is a connection over a `UnixStream`. It signs on with the word of the
   system for who we are (`EXTERNAL`), without having to know it. `discover.rs` finds the bus. Only
   buses on this machine are taken: an address by TCP is no bus for us.
2. **Three threads, and none that the window waits for.** One hears from the session's bus whether
   anybody reads windows. While somebody does, one answers on the bus of those programs. What is
   said goes out by another. When the window has something to say it is put into a queue, and a bus
   that takes nothing for 4096 messages is left. What a program wants done is put into a list, and
   the window is woken by a message of the display server from a second connection to it.
3. **Nothing before somebody asks.** When the window opens it asks the session's bus whether windows
   are read (`org.a11y.Status`), and nobody is started to answer. If they are not, that is all, until
   the desktop says so. If they are, the window says that it is there and what it is called.
   What is in it is put together (`Event::Listened`), and pages are asked for theirs, only once a
   program looks into it, waits for events, or the desktop says that a screen reader runs. No
   site can tell.
4. **What is said is what ADR 100 says**, in the terms of AT-SPI: what something is, its state, words,
   place, value, what can be done with it and what has changed. Text can be read by the letter, the
   word, the sentence and the line, and a program can ask for all headings, links or fields at once
   (`Collection`), which is how one goes through a page by them.
5. **Where the caret is**, and what is chosen, is told as well, for the field that is typed in: in the
   page (`heard::Thing::caret`) and in the window's own fields. Without it nobody hears where they
   are in a word that they correct. Windows is told of it once there is a text pattern there.
6. **What such a program does counts as the reader's doing**, as in ADR 100. The bus is the reader's
   own, and lets nobody else's programs on.

## Alternatives rejected

**`zbus`.** 49 crates (ADR 036), with an async runtime, for one file here.

**`libatspi` or `atk-bridge`.** C libraries in the process that has the reader's files (ADR 032).

**All that is in the window at once (`Cache`).** Other toolkits answer it, so that programs ask less.
A page of 45 things takes 32 ms to ask for one by one; it can come when a reader finds it slow.

**Looking at `org.a11y.Bus` only when Settings say so.** Whoever needs it to read could not read the
switch.

## Consequences

- The next user of the client is input methods (IBus and Fcitx), which speak D-Bus as well.
- Every window opens a connection to the session's bus and a second one to the display server.
- Tables have no grid (`Table`), so that programs which go through one by the cell can't. Where a
  letter is is not told, only where all of a text is. A program can't move the caret.
- What is written in a field that hides it is told as dots, as many as the screen shows.
- Orca has not been tried, since it takes somebody who listens. It has ways of its own for programs
  whose toolkit it knows, and Pelorus is none of them.

## Verification

`crates/px-display/tests/atspi.rs`: a real window, real buses (`dbus-daemon`, which takes every message
apart and drops whoever sends a wrong one) and a desktop that is made in the test: nothing is said
before anybody reads windows, then all of the window is read, headings are found, things are used
and changes heard of, and it goes and comes back. Unit tests in `wire.rs`, `discover.rs`, `text.rs`.
The fuzz target `bus_message` sends anything to the answering side and has every answer be what it says
it is (1.3 million tries without a finding when it was made). Tried by hand with `libatspi`, the
library that Orca goes by, against a page in the browser: read, typed, ticked, slid and pressed.
