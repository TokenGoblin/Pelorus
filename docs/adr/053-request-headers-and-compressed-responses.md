# 053 — What a request says about its sender, and compressed responses

- **Status:** accepted for the interim single-process shell (Phase 18). The
  `User-Agent` string is the one part Phase 19's fingerprinting battery may
  replace, with another constant.
- **Date:** 2026-12-22
- **Phase:** 3 (transport), 19 (fingerprinting)
- **Invariants touched:** none changed. Invariant 4: every header added here is
  a constant, the same for every user on every system, so it identifies nobody.
  Fail closed: a body that does not decode is a failed load, never a guess. No
  third-party crate.

## Context

`px-net` sent `Host` and `Connection` and nothing else. Real servers read more
than that. Several large sites refuse a request with no `User-Agent` outright,
others pick a content type from `Accept`, and a page sent uncompressed is four to
ten times larger than it needs to be, on a loader that still waits for it.

The spec has settled the hard part: section 9 Phase 19 and ADR 001 ask for "a
frozen generic UA with no product identifier". This ADR picks the string and the
headers next to it.

The two decoders a browser needs for text, DEFLATE and Brotli, were already
written here for PNG, WOFF and WOFF2. One lives in `px-image`, the other in
`px-text`, and `px-net` should link neither an image library nor a text shaper.

## Decision

1. **Three constants on every request**: `User-Agent: Mozilla/5.0`,
   `Accept-Language: en-US,en;q=0.5`, `Accept-Encoding: gzip, deflate, br`. None
   depends on the machine, its language, its operating system or this program's
   version. A page asks for another language with its own controls until there is
   a setting, and a setting would have to say what it gives away.
2. **`Accept` by destination**, as Fetch section 4.1 gives it: documents, images,
   stylesheets, and `*/*` for the rest. An author's own `Accept` is kept.
3. **`gzip`, `deflate` and `br` responses are decoded**, in `px-net`, before any
   check that reads the body (integrity, sniffing), as Fetch does. The decoded
   body has the same 32 MiB cap as a plain one, applied before each append. An
   unknown coding, more than three, a wrong checksum or a stream cut short fails
   the load. `deflate` is accepted with and without its zlib wrapper, because
   servers send both.
4. **One crate, `px-compress`**, holds the DEFLATE, gzip, zlib and Brotli
   decoders, moved from `px-image` and `px-text`. It is `std` only, held to the
   panic lints, and has a fuzz target. `px-image` gains its first dependency, a
   first-party one; `px-text` loses its dependency on `px-image`.

## Alternatives rejected

**A `User-Agent` that claims to be another browser.** It would open more doors
with sites that sniff. It also gets pages written for features this engine does
not have, it is untrue, and it goes stale with every release of the browser it
imitates. Phase 23's compatibility list is the measurement that would reopen this.

**Naming the product or the operating system.** Settled by the spec: with few
users, either is close to a name badge.

**No `Accept-Language`.** Some servers answer a request without one with an error
or a language guessed from the address.

**`Sec-Fetch-*` now.** Servers use them to refuse cross-site requests, which
protects the user, so they are worth having. They need the user-activation flag
the shell does not carry yet; recorded in the backlog.

**Zstandard.** No decoder exists here, and no server requires it.

## Consequences

Responses are decoded in the process that holds the network, which is the shell's
one process today and the network process after Phase 19. The decoders are the
same bounded, panic-free code that font and image bytes already reach.

A user who reads another language sees English first on sites that go by this
header.

## Verification

Tests in `px-net` send each coding, nested codings, a bomb, truncations and bad
checksums through a local server, and check the exact header lines on the wire for
every destination. The `decompress` fuzz target runs all four decoders.

Wrong if Phase 23's list shows sites that refuse `Mozilla/5.0` and would serve
another honest constant.
