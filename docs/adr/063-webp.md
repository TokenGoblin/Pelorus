# 063 — WebP is read by our own code, like the other pictures

- **Status:** accepted, by the same standing directive as ADR 042 ("as few
  dependencies as possible"). No crate is added.
- **Date:** 2026-12-23
- **Phase:** 15
- **Invariants touched:** none. Invariant 1 (nothing unsafe) and section 4.3 hold for it as
  for the rest of `px-image`.

## Context

ADR 042 left WebP out and said that a later ADR would decide. Many sites now keep their
pictures in WebP alone, without asking what the browser reads, and those showed their `alt`
text or nothing.

## Decision

`px-image` has a module `webp` that reads what RFC 9649 describes: lossless pictures, lossy
ones (one VP8 key frame, RFC 6386), how much is seen of a lossy one, and animations. It is
some 1500 lines of safe Rust with no floating point, behind the same `Limits`.

Colors come out as libwebp makes them to the last bit, which includes how it spreads chroma
over the pixels and turns it to RGB. The RFCs leave that open, but every browser shows what
libwebp makes, and only an exact match can be checked against it.

What a VP8 stream says for the frames after a key frame is read and dropped. WebP has only
key frames, so VP8 video is not a step nearer.

Requests for pictures say `image/webp` first in `Accept`, and `<source type="image/webp">`
is taken. That tells a site what most browsers tell it.

An animation shows its first frame, like GIF and APNG, until pages have a frame clock.

## Alternatives rejected

- **The `image-webp` crate.** Safe Rust and well tested, and one more maintainer to trust
  with every picture on the web. It adds two dependencies of its own.
- **`libwebp` through bindings.** C, against invariant 1; the overflow of September 2023
  (CVE-2023-4863) was in the code that this module writes in safe Rust.

## Sources

The tables of `tables.rs` are the numbers printed in the two RFCs. They were taken as text
from the `image-webp` crate (MIT or Apache-2.0), which has them from there; none of its code
is used. What libwebp does where the RFCs are silent was followed from its documented
behaviour and checked against its output.

## Verification

38 pictures in `crates/px-image/tests/fixtures/webp` cover each filter, part, segment,
transform and way of keeping alpha, and are compared with what libwebp decodes, to the
byte. So were 542 more with random settings when this was written. The fuzz target
`image_decode` reaches both decoders. This is wrong if it finds a panic, or if a real picture
comes out different from what other browsers show.
