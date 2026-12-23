# 064 — What servers write is read in a process that has no network

- **Status:** accepted by the implementer; it carries out the build spec's section 3 and
  the second half of step 9 of the daily-driver roadmap
- **Date:** 2026-12-23
- **Phase:** 3, and daily driver, step 9
- **Invariants touched:** none changes. 1 (no ambient authority), 4 (the network is in
  `px-net` and `px-update`), 8 (fail closed) and 9 (authority from the channel) now hold for
  what reads TLS and HTTP too.

## Context

ADR 057 put pages into processes of their own and left the network in the window's: TLS,
certificates, HTTP and gzip and Brotli were read next to the profile, the cookies and the
user's files. The code that reads them is safe Rust but for the arithmetic of `ring`.

The build spec asks for "`px-net` as its own process". Taken as written, that process would
have sockets, the cookies of every site and the rules about who may ask for what, and the
broker would have to tell it which site each request is for, which the wire format has no
words for on purpose (`docs/backlog.md`, twice).

## Decision

**The cut is at the bytes.** The window finds the address, opens the connection and moves
bytes. A process, `px-net`, is given what came and says what to send and what it read: the
handshake, the certificate, the framing and the codings. It keeps nothing else. Cookies,
partitions, HSTS, CORS, the page's policy and which connection may be used again stay in the
window, which needs the profile and the reader for them.

**That process has no network.** It runs under the same policy as a page's: no socket, no
file, no other program, one pipe each way. It is told the name a server has to prove, and
that a connection has a number. A server that takes it over can read what other servers send
while it lasts, and lie about its own; it cannot connect to anyone, and what it says to a
server goes to the one the window connected to.

**Nothing goes in before it is shut in,** and the kernel is asked, as for pages. Where that
cannot be done nothing is loaded, and the page says why. There is no way back to reading in
the window: `Net::default()`, which does, is for tests, and the browser says `Net::over`.

**The window believes little of it.** What it says has a size limit for each part, a line it
speaks of has to exist, a header is looked at again for what the parser promises, and what
nobody has taken yet is limited together. One that breaks any of this, or says nothing for
thirty seconds, is ended; the next connection starts another.

**One conversation, two places.** `px_net::talk::Talk` is TLS and HTTP without a socket.
The transport speaks to it through `Line`, whether it is in the same process or in the other,
and the tests of the transport, of saving and of fetching for scripts run both ways.

## Alternatives rejected

**All of `px-net` in the process.** It would hold every cookie and need the network, so what
it could do when taken over is what hurts: send them anywhere.

**A process that has the sockets and no files.** On Windows, a process that is shut in as
pages are may not connect to this computer, and giving that back takes rights that an
installer without an administrator does not have. The rules about who may reach the reader's
own network (ADR 061) would be decided where they could be got round.

**A process for each site.** What a server could read of others would then be nothing. It
costs a process for each open site beside the page's. The cut allows it, since a connection
belongs to one partition, and it is written down in `docs/backlog.md`.

## Consequences

- Bytes are copied twice more. Pages of the tests take about 7 ms longer, most of which is
  starting the process, and that is done while the window opens.
- Names are still resolved by the system in the window's process, by the system's code.
- The bodies of answers are bounded as before, and what is saved is not held whole.
- The certificates the computer trusts are read by the window and sent over once.

## Verification

`crates/px-net/tests/reader_process.rs` looks at the process from outside: the kernel's word
that it is shut in, and what it has open while it holds a connection. The fuzz targets
`net_talk` and `net_vocab` read what servers write and what the process says. This is wrong
if the process is ever seen with a socket or a file, or if a page loads without it.
