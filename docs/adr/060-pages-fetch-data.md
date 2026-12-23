# 060 — Pages fetch data

- **Status:** accepted by the implementer; its privacy choices follow ADR 055, which is
  the owner's
- **Date:** 2026-12-23
- **Phase:** 11, and daily driver, step 12 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 1 (hostile content in sandboxed processes) and 9
  (nobody states who they are): below.
- **Dependencies:** `getrandom`, which is in the tree already, is named directly. See the
  end.

## Context

`fetch` and `XMLHttpRequest` are how most sites get what they show. They are also how one
site would read another's pages with the reader's cookies, and that is decided by rules
(CORS, the page's policy, `SameSite`) that a page's own process cannot be trusted with.

## Decision

**The process asks, the network decides.** A script's request goes to the window as
`Need::Fetch`, in the words of the standard: method, address, headers, body, mode,
credentials. It names no origin and no page. `px_net::browse::Loader::fetch` gives it the
origin and the policies that the network got with the document, refuses the headers and
methods that no script may use whether or not the process did, asks another site first
where the standard has it asked, and answers with what the script may see and no more:

- of an answer that another site does not share, that there was one: no status, no
  headers, no address and not how long it was;
- never a `Set-Cookie`, and of a shared answer only the headers the other site names;
- of a redirect that was not to be followed, that it was one.

A document in a sandbox asks as a stranger, its own site too. An address that a request
says it comes from is believed only within the document's origin.

**Answers come whole.** The process gets an answer once all of it is there, up to 32 MiB,
and there are no streams (`response.body`). What reads a stream finds that it is not
there. A request that is given up is given up at the network as well.

**Nothing waits.** `XMLHttpRequest` with `async` false fails as if there were no network.
It would hold up every page of the site, and the web has been told to do without.

**Scripts are told less than some browsers tell them.** The words after a status
(`statusText`) are always empty, as they are for everybody over HTTP/2, so that a page
does not learn from them what is between it and its reader. The name of a boundary in a
form is counted and not drawn, so that it marks nobody.

**Random bytes are the system's,** and are drawn in the process that asks
(`crypto.getRandomValues`, `crypto.randomUUID`). Without any to be had it is an error;
`Math.random` stays what ADR 040 made it, and is never used in their place.

## Alternatives rejected

**CORS in the page's process,** which knows the request best. It is the process that the
rules are there to stop.

**Random bytes from the broker's seed.** That seed is 64 bits and stretched by a function
that is not meant to keep a secret. Pages make keys out of these.

**Handing over the length of an answer that is not shared.** The Storage API of other
browsers did, and it told sites who was signed in where.

## Consequences

- One more thing on the wire that a taken process can say: a request in another shape than
  a script could have made. `crates/px-net/tests/script_fetch.rs` makes those, and they go
  nowhere.
- At most six things are fetched for a page at a time, requests that a server leaves
  hanging included.
- What is not there yet is in `docs/backlog.md`.

## For a dependency ADR, additionally

`getrandom` 0.4.3 (`px-content`).

- **What it does:** asks the operating system for random bytes.
- **Why not write it:** it is a system call on Linux and a library call on Windows, and
  either needs `unsafe`.
- **Transitive dependencies added:** 0. `Cargo.lock` gains no package: the script engine
  brings this version.
- **Unsafe-line count, audit status:** unchanged; it was in the closure.
