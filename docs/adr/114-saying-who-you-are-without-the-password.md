# 114 — Saying who you are without the password

- **Status:** accepted by the implementer; it follows ADR 109
- **Date:** 2026-12-25
- **Phase:** daily driver, step 20 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 2: as in ADR 109. 11 (ADR 055): what others can read is
  said before anything is typed, and nothing that is not so.
- **Dependencies:** none. MD5 is written here; SHA-256 is the one that TLS has.

## Context

ADR 109 answers servers that take a name and a password as they are (`Basic`). Many cameras,
recorders and older routers want them in the other way (`Digest`, RFC 7616), some of them alone.
Those showed an empty page. They are at home or at work and mostly not encrypted, where the other
way is also the better one: the password does not go over the network, only a number made of it and
of what the server made up for the occasion.

## Decision

- A server that takes both is told in the way that hides the password. It is not told in the plain
  one later without the reader being asked again, so nobody on the way can have it said by
  answering for the server.
- MD5 and SHA-256, each also in its `-sess` form, with `qop=auth` or without. MD5 is broken for
  telling two texts apart, which is not what it does here, and most such servers know nothing else.
- When the server has made up something new, which it does every so often, the request goes out
  once more with that, whatever it was for. The reader hears nothing of it. The same number asked
  for twice is a no.
- Over an address that is not encrypted the panel says what is so: others can read the name and
  the page, the password is not sent as it is, and a short one could be worked out.

## Alternatives rejected

- *A crate for it.* Two pages of code and the examples of the standard to hold them against are
  less to look after than one more dependency.
- *`Digest` only where nothing else is offered.* The password would be readable for nothing.
- *`auth-int`*, which takes the body into the number: nobody asks for it alone.

## Consequences

- `SHA-512-256` and a name that is hidden too (`userhash`) are not there. No such server is known.
- One written so long ago that it hears only `Basic` is told as before.

## Verification

- `crates/px-net/src/digest.rs`: the examples of the standards, and names of all kinds.
- `crates/px-net/src/doors.rs`: which way is taken, and what happens when something new is made up.
- `crates/px-shell/tests/doors.rs`: a camera, from the first question to its picture.
