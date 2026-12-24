# ADR 098: A `<use>` shows an icon of a file

- **Status:** accepted
- **Date:** 2026-12-24
- **Phase:** daily driver, step 4
- **Invariants touched:** none
- **Dependencies:** none added

## Context

ADR 049 draws an inline `<svg>` from the page alone and follows an `href` only to an element of
the same document. Many sites, shops among them, keep all their icons in one file and write
`<svg><use href="/icons.svg#cart"></use></svg>` wherever they want one. In Pelorus all of those
were blank: carts, hearts, stars, arrows, the buttons of a player.

## Decision

1. **The file is asked for as a picture is:** with the page's policy for pictures (`img-src`), the
  lists of the blocker, the referrer rules, the limits on how many and how large, and the cache.
  It is read by the same parser, and like a picture it runs nothing and loads nothing.
2. **Only from the page's own origin,** as SVG 2 has it (section 5.6) and as other browsers do. An
  address elsewhere isn't asked for at all, and a file that was sent on to elsewhere is not used.
  A `data:` address isn't of any origin. A local page has the files beside it, as with pictures.
3. **What is named is copied** into the picture that names it, with what it names in its own file
  and that file's rules (`px_image::svg::Document::lend`). Each name in it gets a prefix that no
  page can write by chance, so an `id` of the file is never taken for one of the page. At most
  10,000 elements are copied, and the limits of a document count for the whole.
4. **The page's rules don't reach into it, and what it inherits does:** `color` and `fill` of the
  `<use>` and of what is around it. That is how sites colour these icons.
5. An address that is the page's own means an element of the page.

## Alternatives rejected

**Asking for it as a script would (`fetch`).** Its answer would be the page's to read, and the
policy for that is another (`connect-src`). Nobody gets to read this one.

**Putting the file into the page.** Its names would be found by scripts and by rules.

## Consequences

- `url(icons.svg#mask)` in `fill`, `mask` or `clip-path` still leads nowhere, and so does the name
  after a `#` in the address of an `<img>`.
- A script sees nothing of what a `<use>` shows (`instanceRoot`), as before.

## Verification

`crates/px-paint/tests/inline_svg.rs` (rules, names, colours, the whole of a file),
`crates/px-shell/tests/images.rs` (`icons_come_from_a_file_of_the_same_site`: what is asked for and
what is not, and the policy), the render page `icons-from-a-file`, and the fuzz target
`image_decode`, which lends from what it has read.
