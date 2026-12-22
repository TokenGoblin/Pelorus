# px-net

Rustls, DoH, HTTP/1.1 and HTTP/2, partitioned pools. Implemented in phase 3.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- One of only two crates permitted to touch the network (px-update is the
  other). CI enforces by symbol audit.
- Connection pools, DNS cache and TLS session cache are keyed by partition
  key. There is no unpartitioned path (invariant 2).
- No unwrap/expect/panic/indexing: this crate parses hostile bytes.
  `[lints] workspace = true` denies them; do not waive them locally.
- No OCSP. It leaks browsing to the CA and violates invariant 4 (§9 Phase 3).
- What a request says about its sender is `secure::USER_AGENT`,
  `secure::ACCEPT_LANGUAGE` and `coding::ACCEPT_ENCODING`: constants, the same for
  everyone (ADR 053). A header that varies by machine, setting or version is a
  fingerprint and needs an ADR. `a_request_says_these_headers_and_no_others`
  pins the full list.
- A compressed body is decoded by `coding` before any check reads it, under the
  same cap as a plain one; one that does not decode is a failed load.
- `transport::Connections` keeps a connection only when the next byte on it cannot
  belong to the last response, repeats a request only if it is safe to repeat and
  no byte of an answer came, and never resumes a TLS session: tickets are filed by
  host, so one would link partitions.
- Loads run on several threads over one `secure::State`. Its locks are held for one
  lookup or store, never across the network.
