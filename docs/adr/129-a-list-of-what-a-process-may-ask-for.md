# 129 — A list of what a process may ask for, on Linux

- **Status:** accepted by the implementer. The build spec asks for it (section 9, phase 17:
  "seccomp-bpf allowlist"); ADR 035 and ADR 043 left it for later.
- **Date:** 2026-12-26
- **Phase:** 17, and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 1 (no ambient authority), 6 (no JIT) and 8 (fail closed)
  are now held by the kernel in more places.
- **Dependencies:** none that is new.

## Context

The processes that read what sites send (`px-content`, `px-net`, `px-mcp`, and `px-gpu`) shut
themselves in before they read a byte. On Linux the second of their two filters was a list of
about 70 calls that are refused: files, sockets, programs. The kernel has well over 300, so a
site that found a mistake in the engine and got to run code of its own had about 250 left that no
page needs, and every call that a future kernel brings. Among them:

- whether a file is there and how large it is (`stat`),
- signals to the browser's own processes, on kernels before 6.12,
- memory that can be run, and files that are only in memory,
- on kernels with the x32 numbers, **every refused call by its other number**: the filter told
  `openat` by 257, and x32 has it as 0x40000101 under the same architecture. Distributions turn
  these off when they start, or leave them out. The filter did not know of them.

## Decision

1. **The second filter is a list of what is allowed** (`px-sandbox/src/allow_linux.rs`), and
   everything else is refused, by whatever number it is asked for. The list has about 40 calls:
   memory, threads, clocks, random bytes, the two pipes, a process's own signals and its end.
2. **About half of them are looked at more closely.** `mmap` and `mprotect` make nothing that can
   be run. `read` is for one pipe and `write` for two. The clocks are the machine's and the
   process's own: Linux lets everybody read the clock of any process, which tells who is there
   and when they are busy. `clone` makes threads and no processes. `clone3` hides its flags where a filter cannot
   read them, so it is answered as by a kernel without it, and libc then uses `clone` (Chromium
   does the same). `tgkill` is for this process only. `prctl`, `futex`, `fcntl` and `prlimit64`
   do what is used of them and no more, and so does `madvise`.
3. **Refused, not killed.** `docs/research/phase-17-syscall-audit.md` had thought of ending the
   process. A call that is refused has given nothing away, and a libc that asks for something
   that nobody measured falls back instead of taking the page with it. Only another architecture
   ends the process, as before.
4. **Before that it lets go of what it got by accident:** descriptors that whoever started the
   browser had left open, the terminal when it writes to one (a build for users only), and the
   right of the kernel to write its memory to the disk when it crashes.
5. **Filters are counted from what the browser itself has.** The browser asks the kernel whether
   both are there (ADR 035), and took two for enough. In a container, or as a service, it may have
   been started under one itself, which its children inherit: then two were there without the
   process having done anything.
6. **The first filter stays** as it is: it is there from the first instruction on, when the
   loader still has to open files.

## Alternatives rejected

- **A longer list of what is refused.** It is out of date with the next kernel.
- **Ending the process, or `SIGSYS`.** See 3. It also turns a missing entry into a crash that
  only shows on somebody else's distribution.
- **Namespaces for processes and the network** (ADR 007's other rung). They would hold what this
  holds in a second way, and many distributions forbid them to a program that is not installed
  with a profile. Still open.

## Consequences

- A library that needs one more call fails at that until it is on the list. The list is one
  place, with a reason for each entry, and widening it is a change that is seen.
- What a hardware graphics driver needs (`ioctl` above all) is not there. `px-gpu` draws with the
  processor. A driver would need a list of its own.
- How many threads a process starts is not limited, and what the kernel needs for each does not
  count against its memory. A filter cannot count. It takes a cgroup (`pids.max`), which is open.
- A confined process cannot be looked into by the reader's other programs either, nor written to
  the disk when it dies (`PR_SET_DUMPABLE`), and so not by a test: what one has open is only
  looked at by an administrator.
- The sanitizers' own calls are refused as well. No test runs a confined process under one.

## Verification

- `allow_linux`'s tests run the filter by hand over every number to 2,000, the x32 ones, and the
  arguments that matter.
- `sandbox_escape_every_forbidden_attempt_is_refused`: 35 attempts from inside the real process,
  and no exceptions any more. New: memory to be run, a file in memory, the whole group of
  processes, a call by its x32 number, one that does not exist yet, the clock of another process,
  and the terminal.
- Every call of the content and network processes was counted from outside (`ptrace`) while the
  release build showed twelve heavy pages, among them editors, maps, a game and shops: nothing
  was refused but the profile's own two attempts at itself and `clone3`.
- Somebody else went through it to break it, with a process of their own under the profile. The
  clocks, the terminal, the count of filters and the descriptors were found that way.
