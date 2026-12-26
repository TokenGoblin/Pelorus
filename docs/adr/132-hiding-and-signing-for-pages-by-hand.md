# 132 — A page can hide, sign and agree on keys: AES, RSA and the curves of NIST, by hand

- **Status:** accepted by the implementer.
- **Date:** 2026-12-26
- **Phase:** 10, and daily driver (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none.
- **Dependencies:** none. Takes the place of ADR 068's decision 2 for what is named here.

## Context

ADR 068 gave a page digests, keyed digests and keys out of a password, and refused the rest. It
said when that would be wrong: "if many of them need what is refused". They do. The fields that
companies which take payments put into a shop hide a card's number in the page with AES and RSA
before it is sent. Programs that sign readers in check what they are told with the public key of
who said it (RSA or P-256), and bind it to a key of the page's own. Without these a shop's last
step fails, and there is nothing else the page could do.

ADR 068 also said that "the choice of a library is due" then, because such code has to take the
same time whatever the key is. Two things had to be weighed for that.

* Whose secrets are they? The page's: it has the key, and could tell it to anybody. What a slow
  or a fast answer would tell somebody else is told to whoever else runs in the same process,
  and those are the pages of one site. The browser's own safe is TLS, which has `ring`.
* What would a library cost? Those in Rust are a dozen crates and more, some still before their
  first release, in the process that runs what strangers wrote. `ring` is C and assembly there,
  has no way to give a key back, and no AES-CBC or OAEP.

## Decision

1. `crypto.subtle` has every method of the standard, for AES-CBC, AES-CTR, AES-GCM and AES-KW;
   RSA-OAEP, RSASSA-PKCS1-v1_5 and RSA-PSS; ECDSA and ECDH with P-256, P-384 and P-521; and what
   ADR 068 has. Keys are read and written as `raw`, `spki`, `pkcs8` and `jwk`, made, wrapped, and
   copied by `structuredClone`.
2. It is written by hand in `px_script::secret`, without `unsafe` and without a dependency.
3. *Using* a key takes a time that does not depend on it, nor on what is hidden, although the
   first of the two points would allow it to:
   * AES works on eight blocks at once, whose bits lie in eight planes. It has no table. The sum
     of GCM is made bit by bit.
   * Numbers have a fixed length and are multiplied as Montgomery has it. The one correction at
     the end is chosen with a mask. A secret power goes through all of its bits, four at a time,
     and looks at each of the sixteen things it could multiply with.
   * Points of a curve are added with one formula that has no exceptions.
   * What was wrong with something hidden is not told: not where a filling was wrong, and not
     what of OAEP was.
4. An RSA answer made with the private key is checked with the public one before it is given out,
   since a slip there would tell the key. There is no shorter way with the two primes (CRT), which
   is four times as fast and the reason for that attack.
5. *Making* an RSA key does not take the same time each time: it tries numbers until two are
   primes. No more than 4,096 bits are made, and 8,192 used.
6. A key can be kept in `indexedDB` and sent to another page of the site, as the programs that sign
   readers in do with one that they made. Whether a page may have it as it is goes with it, and
   what comes in is read as strictly as a key that a page gives.
7. Whatever is refused still ends in a `NotSupportedError`: Ed25519, X25519, and anything newer.

## Alternatives rejected

* **The crates of RustCrypto.** Good ones, and the first choice if this has to grow. Today they
  are at least `aes`, `cbc`, `ctr`, `aes-gcm`, `aes-kw`, `rsa`, `p256`, `p384`, `p521` and what
  those need, and `rsa` has long had an advisory about the time it takes (RUSTSEC-2023-0071).
* **Asking the process that has `ring`.** A page would then get to that process with what it
  likes, for nothing that it could not do itself.
* **Only what pages were seen to use.** That is GCM, OAEP and checking signatures. The rest is
  the same numbers and the same planes.

## Consequences

* A compiler may still turn a mask into a jump. `black_box` is put where a mask is made, and
  nothing more than that can be said in this language.
* A page waits while a key is used: a signature with 2,048 bits is some milliseconds, and making
  such a key may be a second or two.
* There are now two of these in the browser, `ring` and this. They do not share anything, and
  only `ring` guards something of the reader's.

## Verification

Another implementation (OpenSSL's, through Node) and this one get the same 1,478 things to do,
and both read and check what the other hid, signed and made. Known answers are in
`crates/px-script/tests/subtle.rs`. Wrong if what a page hides cannot be read by who it is for,
or if the reader's own secrets ever come to rely on this.
