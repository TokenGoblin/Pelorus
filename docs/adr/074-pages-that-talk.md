# 074 — Pages that talk with a server: `WebSocket`

- **Status:** accepted by the implementer
- **Date:** 2026-12-23
- **Phase:** daily driver, step 11
- **Invariants touched:** none changes. Invariant 11 decides who is told what.
- **Dependencies:** none

## Context

Live chat, stock and price updates, auctions and many forms of support on a shop's page are a
`WebSocket`: one connection on which both sides say what they like. The window has the socket,
a process of its own takes TLS off what comes (ADR 064), and a page process has no network.

## Decision

**It opens as anything a page asks for does.** `Loader::talk` goes through `Session::hop`, so
mixed content, the page's policy (`connect-src`, by the names `ws` and `wss`), the list of
trackers, HSTS and the rule about nearer places (ADR 061) hold for it, and it is told apart
from nothing else. Cookies go with it by the rules for `fetch` with credentials: another
site's page takes none along. The server is always told by whom it is asked (`Origin`), which
is what it can refuse by. It is not told the page's address.

**Only a server that knows what it was asked is talked to.** The answer must be a 101 with the
right `Sec-WebSocket-Accept`, no extension, and a protocol of those the page named. A page is
told of nothing but that it failed.

**What a server says is read where it does the least harm**: in the page's own process, which
it is for in any case. The reader's process takes TLS off and hands the rest on, and the window
moves bytes that it does not look at.

**What a page says is put on the wire by the window.** The page's process says whole messages
(`FromPage::Say`), and `px_net::sock` cuts and masks them. The mask is there to keep a page
from writing bytes of its choice on a connection through somebody else's proxy; a process that
a page has taken over could leave it away.

**There are limits.** Twelve connections and other answers that go on (ADR 073) for a page, 32
MiB for a message, and as much that waits to be sent, after which the connection is cut. A
page that is left or put away has its connections closed at once.

## Alternatives rejected

- **A library** (`tungstenite` and others). A new dependency for a few hundred lines, and most
  of it is the client's I/O, which cannot be used here: the socket, the TLS and the reading
  are in three processes.
- **SHA-1 from a library.** `ring` has it, but it is not a dependency of ours (`rustls` has
  it). Nothing is kept safe with it here: it shows that a server read the key.
- **Compression** (`permessage-deflate`). Servers need not have it, it costs memory for each
  connection, and it has been a way to guess secrets.

## Consequences

- The thread that has the socket looks 60 times a second whether the page has something to
  say, since the standard library cannot wait for both.
- `bufferedAmount` is what was said since the last task, not what the network still has.
- `wss` over HTTP/2 (RFC 8441) is not there, nor is HTTP/2.

## Verification

- `crates/px-net/src/sock.rs`: the key and the piece in the standard, and ten answers that are
  almost right.
- `crates/px-net/tests/web_socket.rs`: with a server, through the reader's process: what is
  asked and by whom, 300 kB there and back, a policy, another site, a page that leaves.
- `crates/px-script/src/dom/socket.rs`: what comes is the same however it is cut up, and
  eleven things that end it.
- `crates/px-shell/tests/scripts.rs`, `a_page_talks_with_its_server`: the interface, from a
  page in the window.
