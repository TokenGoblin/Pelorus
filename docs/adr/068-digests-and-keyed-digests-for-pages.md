# 068 — What of Web Cryptography a page has: digests, keyed digests and keys out of a password, by hand

- **Status:** accepted by the implementer. Decision 2 now holds only for what ADR 132 does not have.
- **Date:** 2026-12-23
- **Phase:** 10, and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none.
- **Dependencies:** none. ADR 016 has the backend of TLS, ADR 041 hashes written in-house.

## Context

`crypto.subtle` was missing. Signing in with an account of another site needs its SHA-256:
OAuth sends a page away with the digest of a secret and has it show the secret when it comes
back (RFC 7636). Without it such a page throws, and nobody can sign in. Digests are also what
shops use to name what they keep, and HMAC to sign what they ask of their own servers.

The whole of Web Cryptography is also AES, RSA and elliptic curves. Those need code that
takes the same time whatever the key is, which is not to be written here, and the libraries
that have it are C and assembly or a dozen new crates, in the process that runs what strangers
wrote.

## Decision

1. `crypto.subtle` has `digest` for SHA-1, SHA-256, SHA-384 and SHA-512, and `importKey`,
   `exportKey`, `generateKey`, `sign`, `verify` and `deriveBits` for HMAC, PBKDF2 and HKDF.
   It is written by hand in `px_script::hash`, without a dependency, as ADR 041's hashes are.
2. Everything else is refused with a `NotSupportedError`, which is what the standard says of
   an algorithm that a browser does not know, so a page can go another way.
3. Only a page that came over a safe connection has it (`isSecureContext`), as in every
   browser.
4. It keeps nothing of the browser's own safe. TLS and updates have their own.

## Alternatives rejected

* **`ring`, which TLS uses already.** It would put its C and assembly into the process that
  runs scripts, and has neither SHA-1 for this use nor a way to give a key back.
* **Nothing, and leaving it out.** A page that finds no `crypto.subtle` rarely has another
  way.

## Consequences

* A page that asks for AES, RSA or a curve is told that there is none. That is some sites'
  way to protect a password before it is sent, and those cannot be signed in to yet.
* A page waits while PBKDF2 runs, and at most ten million rounds are done at once.

## Verification

Known answers are in `crates/px-script/tests/subtle.rs`, from another implementation, at
every length where a block ends. Wrong if a real sign-in page still throws for want of what
is here, or if many of them need what is refused: then the choice of a library is due.
