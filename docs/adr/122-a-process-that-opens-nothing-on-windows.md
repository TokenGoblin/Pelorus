# 122 — A process that opens nothing, on Windows

- **Status:** accepted by the implementer; it carries out decision 1 of ADR 048, which left
  open how reading and the network are taken away
- **Date:** 2026-12-25
- **Phase:** 17, and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 1 (no ambient authority) and 8 (fail closed) now hold on
  Windows for what they say of files and the network.
- **Dependencies:** none that is new. `windows-sys` is used with a few more features, for the
  attempts of a test: `Win32_System_Registry`, `Win32_Networking_WinSock` and
  `Win32_System_Environment`.

## Context

The processes that read what sites send (`px-content`, `px-net`, `px-mcp`) are shut in. On Linux
they cannot open a file or make a connection, and a test has them try. On Windows they were kept
from writing, from starting programs and from the clipboard, and from no more: a site that found a
mistake in the engine and got to run code of its own could read every file of the reader and send
it away. ADR 048 said so, and named two ways out: an AppContainer, or a token with restricting
SIDs.

## Decision

**A token that is restricted to nobody.** Windows gives a process with such a token what both its
user and one of the restricting SIDs may have. The only one here is `S-1-0-0`, which stands for
nobody, and no list of who may have something names nobody. The user and all their groups count
against the token only, and it has no privilege but the one that every program has, to pass
through folders. That takes away files, the registry, pipes and other
processes, with one rule and no list to keep.

**In a container that may do nothing.** The device that every socket is lets everybody open it:
tried on Windows, a process with the token above could. So the token is in an AppContainer too,
made with `NtCreateLowBoxToken`, one for each process, with a random name and no capability. The
filter of Windows that decides about connections lets nothing in such a container speak to a
network or to this computer. (That is a service of Windows. Where somebody has stopped it, the
rest of this still holds, and that does not.) No
profile is registered for it and nothing has to be installed or taken away again.

**The first thread starts with another token,** because the DLLs of a program are files too: the
user's rights without the privileges, at low integrity, which is what the whole process had until
now, in the same container. The process is made waiting, Windows is asked whether it is as it should be, the thread is
given that token, and it starts.

**Only that thread loads them.** Windows has threads of its own load DLLs side by side, and those
wear nothing but the token of the process. Then now and then one found no DLL and the process
ended before it had begun. Before the first thread is started, the process is told in its start
parameters (`LoaderThreads`) that there is to be one.

**The process takes it off before it reads anything.** `enter_content_profile` asks once for
random numbers, whose source is a device, lowers the process to the lowest integrity there is and
reverts to its own token. There is no way back: it can open no token and has nobody to
impersonate. What is loaded by then stays loaded. If a step fails, the process ends.

**The parent asks Windows and not the process** (`verify_stage_two`): that the token of the
process is restricted to nobody and nobody else, that it is in a container without a
capability, that its integrity is the lowest, and that its
first thread wears nothing over it. A page, the network and a program that wants to use the
browser are given to a process only after that, as on Linux.

## Alternatives rejected

**An AppContainer alone, with a profile,** which is what Microsoft describes. It may read much of
Windows and of other programs, it needs the program's own files to be readable by containers, so
an installer that sets that, and a profile for each user that somebody has to take away again. A
browser that is built and started from a folder would not start.

**The container on the token of the process only,** and not on the one it starts with. Windows
does not start a process like that (`STATUS_BAD_IMPERSONATION_LEVEL`).

**A list of what may not be opened,** in the process or by hooks. The process could undo it.

**Leaving it until the installer.** It is the difference between a page that crashes and a page
that reads the reader's documents.

## Consequences

- A program of somebody else that puts a DLL of its own into every process may keep these from
  starting. Then no page is shown and the window says that the sandbox is not there. That is
  what fail closed means, and it is the same with other browsers that do it this way.
- Every program of the browser brings along what it uses of the C runtime
  (`.cargo/config.toml`, and the flags of the gate that builds what is released). A process in a
  container may not look for `vcruntime140.dll` beside the browser, and did not find it. What
  else it needs is of Windows and is looked for there first. It also means that the reader's
  computer need not have that runtime installed.
- Nothing in these processes can load a DLL later. What they need has to be there before.
- What stays: the memory and the pipes that the process was given, clocks, and whatever mistake
  there is in Windows itself. Where the browser was started with a file or a pipe for its
  messages (`stderr`) the process may write to that, and not read it. A console it is not given:
  it could be read there, and be sent commands of its own. The part of Windows that draws windows is switched off for them.

## Verification

`crates/px-content/tests/sandbox_escape_windows.rs`, with the real program. It tries to open a
file, two directories, a new file, a pipe of Windows, the registry, itself and the browser, to
start a program, and to make two connections with sockets that it made while it still could, one
to this computer and one to an address elsewhere. Every answer has to be "access denied", or for
the connection to this computer none at all, since Windows drops that without a word. The control
beside `px_sandbox::probe` does the same without the profile and is denied nothing. The handles
that the process has are listed from outside, and none may be of another process, a token or a
job. It is started forty times, and has to begin each time. All of it runs on Windows with every
change, in the gate `sandbox`.

Tried once by hand on such a machine (2026-12-25): a question to a name server in a single
message, which needs no connection, is answered to the control and not to the process, though
Windows does not say that it was not sent; and a file on a volume with FAT32, which has no lists
of who may read, is refused.
