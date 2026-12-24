# ADR 082: Words in drawings

- Status: accepted
- Date: 2026-12-24
- Phase: 15 (pictures), with inline `<svg>` (ADR 049, 051)
- Invariants touched: none
- Dependencies: none

## Context

ADR 049 left `<text>` out, because `px-image` has no fonts. Shops have words in drawings:
"-20%" on a badge, the name in a logo, the numbers along a size chart. They were missing, with
nothing to say so.

## Decision

1. **`px-image` asks whoever draws for letters** (`svg::Letters`): a text, a family, a weight
   and a slant give outlines, one em being a fixed length. It places and draws them like any
   other shape, so what holds for shapes holds for words: strokes, gradients, transforms and
   all limits. It still has no dependency, and without letters it draws no words.
2. **`px-paint` has the letters** (`svg_words::Writer`), from the shaping that text and
   canvases have (`px_layout::words`).
3. **The page's cascade says how words in an inline `<svg>` look.** The attributes for it are
   hints like the others. `text-anchor`, the baselines, `paint-order`, `clip-rule`,
   `stop-color`, `stop-opacity` and `vector-effect`, which stylo's Servo half does not know, go
   through it as other such properties do (`px_css::lacking`).
4. **Which fonts there are depends on who can look.** A drawing that is a part of the page has
   those of the page. A picture has none of the page's, as in other browsers. The copy of a
   picture that a page can read back from a canvas has the bundled fonts only, so that it says
   nothing of the computer (invariant 11, ADR 069).

## Alternatives rejected

**Laying the words out as boxes**, as other engines do. Selecting them and finding them in the
page would come with it. It is another layout for something that is a picture here, and words
in drawings are short.

**Giving `px-image` a font crate.** The decoder of what strangers send is to stay small.

## Consequences

Words in a drawing cannot be selected or found with Ctrl+F. Not done: `textPath`, `rotate`,
`textLength`, `baseline-shift`, lines under words, and text from top to bottom.

## Verification

`crates/px-image/tests/svg.rs`, the part *words*; `crates/px-paint/tests/inline_svg.rs`
(`words_look_as_the_page_says`); the page `svg-text` of the render suite; the fuzz target
`image_decode` draws words too.
