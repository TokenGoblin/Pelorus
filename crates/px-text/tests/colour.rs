//! Glyphs with colours of their own: `PxEmoji.ttf` has each kind.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use px_text::colour::{Blend, Coloured, FINE, Fill, Part, Shape, Step, Tint};
use px_text::font::Font;

const EMOJI: &[u8] = include_bytes!("../../../tests/fonts/PxEmoji.ttf");
const TEXT: &[u8] = include_bytes!("../../../tests/fonts/PxText-Regular.ttf");

fn font() -> Font {
    Font::from_bytes(EMOJI).unwrap()
}

fn steps(c: char) -> Vec<Step> {
    let f = font();
    match f.coloured(f.glyph_index(c).unwrap()) {
        Some(Coloured::Drawing(steps)) => steps,
        other => panic!("{c}: {other:?}"),
    }
}

fn shapes(c: char) -> Vec<Shape> {
    let fill = |s| match s {
        Step::Fill(shape) => Some(shape),
        _ => None,
    };
    steps(c).into_iter().filter_map(fill).collect()
}

const RED: [u8; 4] = [0xd0, 0x20, 0x20, 0xff];
const BLUE: [u8; 4] = [0x10, 0x50, 0xd0, 0xff];
const GOLD: [u8; 4] = [0xf0, 0xc0, 0x20, 0xff];

/// The colour at a point in font units.
fn at(shape: &Shape, x: i32, y: i32) -> [u8; 4] {
    shape.fill.at(x * FINE, y * FINE, [1, 2, 3])
}

#[test]
fn layers_have_the_colours_of_the_font_or_that_of_the_text() {
    let star = shapes('⭐');
    assert_eq!(star.len(), 2);
    assert!(matches!(star[0].fill, Fill::Plain(Tint::Own(GOLD))));
    assert!(matches!(star[1].fill, Fill::Plain(Tint::Own(RED))));
    let [(x0, y0, x1, y1)] = [star[1].outline.bounds().unwrap()];
    assert_eq!([x0, y0, x1, y1].map(|v| v / FINE), [300, 250, 500, 450]);
    let man = shapes('⛄');
    assert!(matches!(man[0].fill, Fill::Plain(Tint::Text(255))));
    assert_eq!(at(&man[0], 0, 0), [1, 2, 3, 255]);
}

#[test]
fn colours_go_into_each_other() {
    // From left to right.
    let line = &shapes('⌚')[0];
    assert_eq!(at(line, 50, 0), RED);
    assert_eq!(at(line, 0, 700), RED);
    assert_eq!(at(line, 400, 300), BLUE);
    assert_eq!(at(line, 750, 0), GOLD);
    let half = at(line, 225, 0);
    assert_eq!(half, [0x70, 0x38, 0x78, 0xff]);
    // From the middle out, and again from half way.
    let round = &shapes('⚡')[0];
    assert_eq!(at(round, 400, 750), at(round, 800, 350));
    assert_ne!(at(round, 450, 350), at(round, 500, 350));
    // All the way round.
    let sweep = &shapes('⛔')[0];
    let points = [(700, 400), (400, 700), (100, 300), (350, 100)];
    let mut seen = points.map(|(x, y)| at(sweep, x, y)).to_vec();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 4);
}

#[test]
fn what_is_put_together_by_itself() {
    let all = steps('✅');
    let kind = |s: &Step| match s {
        Step::Fill(_) => 'f',
        Step::Push(_) => '(',
        Step::Pop => ')',
    };
    assert_eq!(all.iter().map(kind).collect::<String>(), "(f(f))f");
    let Step::Push(blend) = &all[2] else { panic!() };
    assert_eq!(*blend, Blend::Parts(Part::Outside, Part::None));
    // Half the size, and moved.
    let Step::Fill(last) = &all[6] else { panic!() };
    let (x0, y0, x1, y1) = last.outline.bounds().unwrap();
    let units = [x0, y0, x1, y1].map(|v| v / FINE);
    assert_eq!(units, [325, -200, 675, 150]);
    assert!(matches!(last.fill, Fill::Plain(Tint::Own([.., 0x80]))));
}

#[test]
fn a_picture_says_where_it_goes() {
    let f = font();
    let heart = f.glyph_index('❤').unwrap();
    let Some(Coloured::Picture(p)) = f.coloured(heart) else {
        panic!()
    };
    assert!(p.png.starts_with(b"\x89PNG"));
    // 16 pixels where 20 are the em, two to the right of where the outline starts; the lower
    // edge is the baseline.
    let place = [p.left, p.top, p.wide, p.high].map(|v| v / FINE);
    assert_eq!(place, [200, 800, 800, 800]);
}

#[test]
fn letters_have_the_colour_of_the_text() {
    let f = Font::from_bytes(TEXT).unwrap();
    assert!(!f.has_colours());
    assert!(f.coloured(3).is_none());
    // Nor has a part of an emoji by itself.
    let f = font();
    assert!(f.has_colours());
    assert!(f.coloured(9).is_none());
}

#[test]
fn a_font_that_lies_draws_nothing_and_ends() {
    for i in 0..EMOJI.len() {
        for flip in [0xff, 0x01, 0x80] {
            let mut bytes = EMOJI.to_vec();
            bytes[i] ^= flip;
            if let Ok(f) = Font::from_bytes(bytes) {
                for g in 0..f.num_glyphs().min(12) {
                    let _ = f.coloured(g);
                }
            }
        }
    }
}
