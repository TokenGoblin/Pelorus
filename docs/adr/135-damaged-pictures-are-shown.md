# 135 — A picture that is cut off or damaged is shown as far as it came

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 14 (images)
- **Invariants touched:** none
- **Dependencies:** none new

## Context

The decoders of `px-image` (ADR 042, ADR 063) took a file whole or not at all. A JPEG without its
last two bytes, a PNG whose checksum some tool forgot to write anew, or a photo whose transfer
stopped short gave `onerror` and an empty box. The web has many of these, every other browser shows
them, and whoever made the page never saw anything wrong.

ADR 042 also refused JPEGs in the four inks of printing. Shops get such photos from their
suppliers and put them up as they are.

## Decision

1. **What came is shown, once some of the picture was read.** Rows of a PNG, GIF, BMP or WebP that
   did not come are transparent, blocks of a JPEG grey. Frames of an animation that did not come
   are left out. The size is always the one that the file says.
2. **A file of which nothing can be shown is an error,** as before: a page has its `onerror` for it.
3. **The checksums of a PNG are not looked at.** They are there to find damage, and what is
   damaged is shown all the same. They never kept anybody from anything: whoever wants a decoder to
   read something puts the right ones in.
4. **`Limits` are no damage.** What goes past them is refused whole, however much was read.
5. **JPEGs in CMYK and YCCK are read** as other browsers read them, without their profile.

`px_compress::inflate::zlib_so_far` is for this alone. Fonts and what comes over the network stay
strict (ADR 050, ADR 053): of these a part is worse than nothing.

## Alternatives rejected

**Only leaving out the checks that are wrong most often.** Every one of them turned up in real
files, and the reader cannot tell which it was.

**Asking the server for the file again.** It is as damaged there.

## Consequences

- More of a hostile file is read than before, by the same code, under the same limits and in the
  same locked-down process.
- A JPEG that is damaged in the middle is grey from there on, where some other decoders pick it up
  again at the next restart marker.

## Verification

* Wrong if a file cut off after any byte, or changed in any, makes a decoder panic or allocate past
  its limits: the hostile battery of every fixture, and the fuzz target `image_decode`.
* Wrong if what came before the damage is not as in the whole file: the tests named
  `the_rows_that_came_…`, `a_file_that_is_cut_off_…` and `a_file_without_its_end_marker_is_whole`.
* Wrong if a CMYK or YCCK file differs from Pillow's reading of it (fixtures `cmyk`, `ycck`).
