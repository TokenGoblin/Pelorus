# px-compress

First-party, std-only decompressors: DEFLATE, zlib, gzip and Brotli. ADR 053.
Used for PNG (`px-image`), WOFF and WOFF2 (`px-text`) and compressed HTTP
responses (`px-net`).

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` -- it applies here too; this file only adds what is local.

## Local invariants

- No dependencies. std only (ADR 053). Decompression only: nothing in the
  product compresses.
- Every byte decoded here is hostile. Held to the panic lints
  (`[lints] workspace = true`): no unwrap, expect, panic or indexing in non-test
  code.
- Every entry point takes the most bytes it may produce and checks it before each
  append, so a decompression bomb stops at the caller's number. No allocation is
  sized by a length field in the input.
- A checksum the format carries is checked. A stream that is cut short is an
  error, never a shorter result.
- Hostile-input tests, the reference encoder's vectors, and the `decompress` fuzz
  target cover every decoder.
