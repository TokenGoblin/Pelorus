# ADR 088: HTTP/2, written here

- Status: accepted by the implementer; it carries out the build spec, whose phase 3 lists
  HTTP/2, and is the ADR that ADR 015 said there would be
- Date: 2026-12-24
- Phase: 3, and daily driver, steps 12 and 13
- Invariants touched: 2 (state by the site at the top), 4 (the network in `px-net`) and 8
  (fail closed), which it keeps
- Dependencies: none new

## Context

ADR 015 put HTTP/2 off until something needed it: a site that cannot be reached without, or
a need for many requests at once for a reason other than that. The second is here. The list
of a shop has fifty photos and as many scripts, mostly from one server. Over HTTP/1.1 they
come six at a time, each connection waiting a whole journey between two of them. Shops have
been built for the other way for ten years: many small files, from one place.

It also said what was to be decided: a library and what comes with it, or our own, with
numbers. `h2` needs `tokio`: about twenty new crates, an executor in the process that reads
hostile bytes, and more unsafe code than all we have. Since ADR 064 there is a better place
for our own than there was then: what reads servers has no socket, no thread and no clock.

## Decision

**We read and write it ourselves.** `px_net::hpack` packs and unpacks headers (RFC 7541), and
`px_net::http2::Session` is our end of a connection (RFC 9113): bytes in, bytes and answers
out. Both are in the process that reads for the window and nowhere else.

**The server chooses.** TLS offers `h2` before `http/1.1`. What the server picks is spoken, and
there is no going over from one to the other. In the clear there is HTTP/1.1 only, and a
`WebSocket` still has a connection of its own.

**A request on it is a line like any other.** The window says that a line is one of many on a
connection, and asks, hears and closes it as before (ADR 064). So nothing above the transport
knows which it was, and a request is written once, for HTTP/1.1, and taken apart on the other
side. Two threads move the bytes of a connection, one each way, and neither waits for the
other.

**One connection for each site at the top and server, never fewer.** The connection is found by
the partition like everything else (invariant 2). Browsers may send requests for another host
over it when the certificate covers that host; we do not, since it would tie together what the
reader opened apart. The first request to a server opens it and the others wait until it is
known what the server speaks.

**What a server can make us do is bounded,** each thing by itself: the length of a frame, a
block of headers before and after it is unpacked, the memory of the packer, how much of a body
may be on its way before somebody has taken it, and how many frames may come that bring
nothing. What a server pushes without being asked is refused.

**What is wrong with one answer ends that one,** and what leaves the two sides in doubt about
where they are ends the connection. A request goes again if the server says that it has not
looked at it, whatever it is, and otherwise only if it may be sent twice and nothing of an
answer had come. One that may not be sent twice does not go over a connection that has been
quiet for ten seconds, which may be dead.

**Cookies are not packed.** How long a packed request is says something about what is in it, and
a page chooses a part of it. Cookies and the like are written out each time and remembered by
nobody.

**Up to 24 things of a page are fetched at once,** and from a server that takes one request
after another still six.

## Alternatives rejected

**`h2` and `tokio`.** See above.

**HTTP/3.** It is faster where the network loses much, and would bring a transport protocol of
its own and more cryptography into the process. Every server that has it has HTTP/2.

**Streams given to the window as they are.** It would have to know of windows and resets, and
read what a server chose, where the cookies are.

## Consequences

- A server sees one connection where it saw six, and what our side says of itself on it is the
  same for every reader: the settings, their order and that of the headers are constants.
- One slow or lost packet holds up everything on a connection, as it does for every browser
  that speaks HTTP/2.
- The most a server can have waiting in memory is 2 MiB for each answer, and there are at most
  100 of those on a connection.
- The priorities that a page gives (`fetchpriority`) are not passed on.

## Verification

The examples of RFC 7541, and tests of the session frame by frame, are beside the code.
`crates/px-net/tests/many.rs` runs the whole way against a server over TLS: requests that are
only answered once all of them are there, 5 MB answers beside each other, a server that goes,
one that hangs up, and one that speaks HTTP/1.1 alone. The fuzz target `net_http2` writes the
server. It was tried by hand against the servers of nghttp2 and of two public networks. This is
wrong if two sites are ever seen on one connection, or if a server can make the process hold
more than what is said above.
