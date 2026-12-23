# 057 — Pages are read in processes of their own

- **Status:** accepted by the implementer; it carries out the build spec's section 3
- **Date:** 2026-12-23
- **Phase:** daily driver, step 9 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 1 (no ambient authority), 8 (fail closed) and 9
  (authority from the channel) now hold for the pages a reader opens, and not only for
  the parts that were tested apart.

## Context

`px-shell` parsed, styled, laid out and drew what sites sent in the process that owns the
window, the profile and the network, with every right the user has. The broker, the
sandbox and the wire format existed and nothing used them. Script comes next, and must not
run there.

## Decision

**What reads a page is a crate, `px-page`, that only `px-content` links.** From the bytes
to the pixels, with links, forms, selection, find and scrolling: all of it needs the
document, so all of it is where the document is. The window has pixels, a title, an
address and a scroll position. `cargo xtask unsafe-headers` refuses any other crate that
depends on `px-page`; tests of the window may, and put one behind it in their own process
(`px_page::Local`).

**A tab's page of an origin has a process,** which it shares with that origin's other
pages in the same tab. A local file is an origin of its own. Our own pages share one
between all tabs. At the limit of processes a page is refused with a sentence that says so
and is never put in with another site.

**Nothing of a page goes in before the process is shut in.** It is spawned under the
policy or not at all, and then on Linux the kernel is asked, not the process, whether the
second stage is on. A machine that cannot do it opens no page and says why. One process
that has done all this and holds nothing waits for the next site, because starting one
takes longer than drawing most pages.

**The page asks, the window decides.** The process has no address it could fetch. It names
what it needs (`Need`) and the loader, which holds the document's policy, referrer and
partition, fetches it or says no. The page's own policy is applied there too: whether an
inline style may be used is a question to the window and not a decision of the process
that a hostile page may have taken over.

**The reader's acts are what let a page act.** Copying, pasting, following a link and
sending a form happen only when the process says so in answer to a key or a click that can
mean that, once for each.

**Fonts of this computer** are found by the broker and sent, by the character or the
generic family that needs one. The process never learns a font's name or path.

**The window waits for no page.** Each process has a thread that reads what it says into a
short queue, so one that floods waits for the window. One step is in flight at a time;
moves of the pointer and the wheel are put together while it is. A process that says what
does not decode, or speaks of a page it was not given, is ended. Closing the last page of
one ends it whatever it is doing.

**Pixels are sent as the rows that changed**, through the pipe.

## Alternatives rejected

**A process for each tab.** Two sites in one tab's history would share memory, which is
what a compromised page would read first.

**Sending the display list and drawing in the window.** Less to send, but the rasterizer,
the font reader and the picture decoders would then meet hostile input next to the user's
files. That is most of what this is for.

**Shared memory for the pixels.** Faster for a page that changes everywhere at once. It
needs `unsafe` in the window and a second kind of channel to review; the pipe is measured
first (`docs/backlog.md`).

## Consequences

- What a compromised page process can still do: read its own origin's page in that tab,
  draw anything in the page's area, say a wrong title, ask the loader for what the page's
  policy allows, and send a form or follow a link when the reader clicks or presses Enter.
- The network, the cookies and the profile are still in the window's process. TLS and HTTP
  are parsed there. A process for them is the second half of step 9.
- On Windows there is no second stage, so there the process keeps the profile it was
  created with (ADR 048).
- A page may use 1 GiB; one that needs more is lost, and the tab says so.
