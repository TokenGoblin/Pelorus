# px-image

First-party, std-only image decoders: PNG (including APNG), GIF, JPEG
(baseline and progressive), BMP and ICO, plus static SVG (`src/svg/`, ADR 049).
Phase 15. ADR 042.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` -- it applies here too; this file only adds what is local.

## Local invariants

- No dependency but `px-compress`, a workspace crate that holds the zlib decoder
  (ADR 042, 053). The `image` crate named in the build
  spec section 3 is replaced by this crate; do not add it, or any codec crate.
- Every byte decoded here is hostile. Held to the panic lints
  (`[lints] workspace = true`): no unwrap, expect, panic or indexing in
  non-test code. Use `get`, iterators and checked arithmetic.
- Allocation happens only after the limit check. Every buffer whose size comes
  from the input is obtained through `Budget` (`src/limits.rs`), which checks
  `Limits` first and uses `try_reserve_exact`. A new decoder allocating from a
  header field without `Budget` is a bug.
- Deterministic output. No floating point anywhere in a decode path: the same
  bytes give the same pixels on every platform. JPEG uses the libjpeg "islow"
  integer IDCT, fancy (triangle) chroma upsampling and fixed-point YCbCr.
- Output is always RGBA8 (straight alpha). Animated frames are full-canvas,
  already composited.
- Unsupported is an error, never a guess: arithmetic-coded, 12-bit and lossless
  JPEG and other unsupported features return `Unsupported`.
- A file that is cut off or damaged is shown as far as it came, once some of it
  was read (ADR 135). `LimitExceeded` always refuses the whole file.
- The PNG decoder started as a copy of
  `crates/px-paint/src/png.rs`; the duplication is recorded in
  `docs/backlog.md` and is to be removed by making px-paint depend on this
  crate. Do not make this crate depend on px-paint.
- Every format has hostile-input tests (truncation at every byte, byte
  corruption, bombs, random bytes) and a fuzz target `image_decode`.
- `svg/` is the one non-codec module: a static SVG renderer (ADR 049). It never
  loads, runs or follows anything outside the document (no `<image>`, script,
  `<foreignObject>`, external `href`/`url()`, `@import`; XML entities are never
  defined). All numbers are saturating Q16.16 (`svg/fixed.rs`): no floats, and no
  plain `+`/`*` on input-derived values (release builds trap on overflow). Every
  bound lives in `doc.rs`/`render.rs`; anything that can multiply work (`use`,
  dashes, points, edges) is counted. A new feature needs a hostile test in
  `tests/svg.rs` first.
  The same document is rendered again by `px-paint` at the size it is drawn
  (`Document::render(w, h)`; ADR 051), so `render` must stay correct and bounded at
  any size, and a render over a bound is an error the caller falls back from.
  `Document::add_page_style` lets page CSS in (ADR 051): it is bounded in text,
  rules and match work, never adds capability, and uses only this module's selector
  subset.
