# 065 — Pages in frames: the window puts them together, and no page sees another

- **Status:** accepted by the implementer; it carries out phase 14 and step 14 of the
  daily-driver roadmap, and replaces ADR 045, whose recommended answers it takes
- **Date:** 2026-12-23
- **Phase:** 14, and daily driver, step 14
- **Invariants touched:** none changes. 2 (partitions) and 9 (authority from the channel) are
  what this is made of.

## Context

An `<iframe>` puts a page of one site into one of another: a video, a map, a payment form,
and most advertisements. ADR 045 was written before pages had processes (ADR 057), a window
that draws them, and scripts. Most of what it proposed is there now under other names, so
what is left is where a frame's page goes, who puts the pictures together, who decides where a
click goes, and what the pages may do to each other.

## Decision

**A frame of another origin has a process of its own.** The key is the origin of the page at
the top and the frame's own, with the tab: a third party in two sites is in two processes,
and two sites in one tab in one never. What is of the origin of the page at the top is in
its process. A page in a sandbox that takes its origin away is alone. Past the limit of
processes a frame says that it cannot be shown; it is never put in with another.

**The window knows where everything is.** A page says of a frame what the markup says of it,
and in each picture where its box is, what cuts it off, how solid it is, and what is drawn
over it, as pixels. The window loads the page, puts the pictures together, and tells nobody
what it sees. The page around a frame never gets a pixel of it, nor its size or address; the
page in a frame is told its size, its name, how many pages are around it and whether all of
them came safely.

**The window decides where a click goes,** by where the frames are and what the page says is
in front of them, and not by asking each page in turn as ADR 045 had it. A page can lie
about that, but only about its own frames, which it places anyway. What is typed goes to the
page that was pressed last. A wheel that one page has no use for goes to the one around it,
which gets no more of it than was turned.

**Nobody takes the reader away.** A page in a frame sends the page at the top somewhere only
when it is of its origin or the reader has just done something in it. HTML lets a frame
without a sandbox do so at any time; browsers have stopped that in different ways, and this is
the plainest. It opens a tab only when the reader did something, and the two know nothing of
each other. It saves no file, since a file in the reader's folder should come from the page
that they see the name of.

**What is kept is kept apart.** Cookies and storage of a frame are by the page at the top
too (invariant 2), so that a site cannot follow a reader by being in many others. `SameSite`
cookies go only where every page around the frame is of the site. Trackers in frames are not
asked for, and leave them empty.

**Pages know each other only as windows of another origin,** also when they are of the same:
they can send messages, send each other to addresses and compare each other, and the rest is
a `SecurityError`. The window says who sent a message and of what origin. Values are copied by
the sender and read again by the receiver as something a stranger wrote
(`px_websec::parcel`).

**Limits:** 8 pages deep, 128 frames in a tab, 256 MiB of their pictures, 60 MiB for a
message (it was 2: photos go to workers this way), and 64 MiB of messages waiting for a page that does not read them. A page is never in
itself.

## Alternatives rejected

**The page around a frame draws it.** It is simpler and needs its pixels, which are what is not
to be known: they say whether the reader is signed in somewhere.

**One process for each origin, whoever it is in.** Fewer processes. Two partitions would share
one memory, and invariant 2 would be a promise and not a wall.

**Same-origin frames that reach into each other** (since done: ADR 093). They would have to be one realm of scripts,
or two in one engine; the engine lends the page to one at a time. It is the one thing here that
breaks what the web may do, and it is in the backlog with what it would take.

**Asking the page what is under the pointer.** It is a round trip for each page a click goes
through, and a page that hangs would hold up what is in it.

## Consequences

- A page with frames of ten sites has ten processes more. They go when it does.
- What a page draws over a frame is drawn three times: once as it is, and on white and on
  black to know how solid it is. Only when something is there.
- `contentDocument` is always null, `parent.document` always an error, and scripts that
  write into an empty frame write nowhere. ADR 093 has changed that for pages of one origin.
- A place in a frame is not in the history: going back leaves the page. (ADR 118 changes
  this.)
- `window.open` returns null, so a page cannot talk to a window it opened. Signing in through
  a small window of another site needs that, and is in the backlog.

## Verification

`crates/px-net/tests/navigate.rs` has what goes over the wire, `crates/px-shell/tests/frames.rs`
what the reader sees and does, `crates/px-content/tests/framed.rs` the processes, looked at from
outside, and `px-hostile` a page that says of its frames what cannot be. The fuzz targets
`page_vocab` and `parcel` read what is said. This is wrong if two origins are ever seen in one
process, if a page can tell anything of what is in its frame but that something came, or if one
gets the reader's clicks that were meant for another.
