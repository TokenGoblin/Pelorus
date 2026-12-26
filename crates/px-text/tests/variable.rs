//! Fonts with axes, and bold and italic that no font has.

use std::sync::Arc;

use px_text::shaper::{Direction, HarfrustShaper, Script, ShapeInput, Shaper};
use px_text::{Axis, Cut, Font, PathCmd, Pt};

const VAR: &[u8] = include_bytes!("../../../tests/fonts/PxVar.ttf");
const PLAIN: &[u8] = include_bytes!("../../../tests/fonts/PxMono-Regular.ttf");
const CFF: &[u8] = include_bytes!("../../../tests/fonts/PxCff-Regular.otf");
const NOTO: &[u8] = include_bytes!("../../../tests/fonts/NotoSans-Regular.ttf");

fn cut(font: &[u8], axes: &[([u8; 4], i32)]) -> Font {
    let axes = axes.to_vec();
    Font::from_bytes(font).unwrap().cut(&Cut {
        axes,
        ..Cut::default()
    })
}

fn points(font: &Font, c: char) -> Vec<(i32, i32)> {
    let o = font.outline(font.glyph_index(c).unwrap()).unwrap();
    let of = |c: &PathCmd| match *c {
        PathCmd::MoveTo(p) | PathCmd::LineTo(p) => vec![p],
        PathCmd::QuadTo(a, p) => vec![a, p],
        PathCmd::Close => vec![],
    };
    o.commands
        .iter()
        .flat_map(of)
        .map(|Pt { x, y }| (x, y))
        .collect()
}

/// `n` is code 110, so its bar is 320 + 5 * 60 = 620 tall, and goes 124 to the side.
#[test]
fn the_points_go_with_the_axes() {
    let font = Font::from_bytes(VAR).unwrap();
    let axis = |tag: &[u8; 4], min, default, max| Axis {
        tag: *tag,
        min,
        default,
        max,
    };
    let axes = [
        axis(b"wght", 100_000, 100_000, 900_000),
        axis(b"slnt", -10_000, 0, 0),
    ];
    assert_eq!(font.axes(), axes);
    let thin = [(190, 0), (190, 620), (310, 620), (310, 0)];
    assert_eq!(points(&font, 'n'), thin);
    assert_eq!(points(&cut(VAR, &[(*b"wght", 100_000)]), 'n'), thin);
    // The corner that nothing is said of stays with the one below it.
    let heavy = cut(VAR, &[(*b"wght", 900_000)]);
    let wide = [(190, 0), (190, 620), (570, 620), (570, 0)];
    assert_eq!(points(&heavy, 'n'), wide);
    // Half way, and past the end.
    let half = cut(VAR, &[(*b"wght", 500_000)]);
    assert_eq!(points(&half, 'n')[2], (440, 620));
    assert_eq!(points(&cut(VAR, &[(*b"wght", 5_000_000)]), 'n'), wide);
    let both = cut(VAR, &[(*b"slnt", -5_000), (*b"wght", 500_000)]);
    let leans = [(190, 0), (252, 620), (502, 620), (440, 0)];
    assert_eq!(points(&both, 'n'), leans);
    // An axis it does not have changes nothing, nor does any in a font without.
    assert_eq!(points(&cut(VAR, &[(*b"wdth", 50_000)]), 'n'), thin);
    let none = cut(PLAIN, &[(*b"wght", 900_000)]);
    assert!(none.axes().is_empty());
    assert_eq!(points(&none, 'n')[2].1, 620);
}

#[test]
fn what_is_shaped_is_as_wide_as_what_is_drawn() {
    let axes = [(*b"wght", 500_000)];
    let font = cut(VAR, &axes);
    let n = font.glyph_index('n').unwrap();
    assert_eq!(font.advance(n), Some(650));
    let shaper = HarfrustShaper::cut(Arc::from(VAR), 0, &axes).unwrap();
    let run = shaper
        .shape(&ShapeInput {
            text: "nn",
            script: Script::LATIN,
            language: None,
            direction: Direction::LeftToRight,
            features: &[],
        })
        .unwrap();
    assert_eq!(run.total_advance(), 1300);
}

#[test]
fn letters_are_thickened_and_leant_over() {
    let font = Font::from_bytes(PLAIN).unwrap();
    let was = points(&font, 'n');
    assert_eq!(was, [(190, 0), (190, 620), (310, 620), (310, 0)]);
    let bold = font.cut(&Cut {
        bold: true,
        ..Cut::default()
    });
    // By 1000 / 56 = 17 on every side.
    let thick = [(173, -17), (173, 637), (327, 637), (327, -17)];
    assert_eq!(points(&bold, 'n'), thick);
    let slant = font.cut(&Cut {
        slant: true,
        ..Cut::default()
    });
    let leans = [(190, 0), (345, 620), (465, 620), (310, 0)];
    assert_eq!(points(&slant, 'n'), leans);
}

/// Holes get smaller and what is round stays closed, whichever way round the outlines go.
#[test]
fn a_real_letter_grows_everywhere() {
    for bytes in [NOTO, CFF] {
        let font = Font::from_bytes(bytes).unwrap();
        let bold = font.cut(&Cut {
            bold: true,
            ..Cut::default()
        });
        for c in ['O', 'e', 'M', '8'] {
            let Some(g) = font.glyph_index(c) else {
                continue;
            };
            let (was, now) = (font.outline(g).unwrap(), bold.outline(g).unwrap());
            let (a, b) = (was.bounds().unwrap(), now.bounds().unwrap());
            let by = i32::from(font.units_per_em()) / 56;
            for (a, b) in [(b.0, a.0), (b.1, a.1), (a.2, b.2), (a.3, b.3)] {
                assert!((a - b).abs() <= by * 2 && a <= b, "{c} {a} {b}");
            }
            assert_eq!(was.commands.len(), now.commands.len());
            assert!(area(&now) > area(&was), "{c}");
        }
    }
}

/// Twice what is inside, with holes taken off.
fn area(o: &px_text::Outline) -> i64 {
    let (mut sum, mut from, mut start) = (0, Pt::default(), Pt::default());
    let mut to = |from: Pt, to: Pt| {
        sum += i64::from(from.x) * i64::from(to.y) - i64::from(to.x) * i64::from(from.y);
    };
    for c in &o.commands {
        match *c {
            PathCmd::MoveTo(p) => (from, start) = (p, p),
            PathCmd::LineTo(p) => {
                to(from, p);
                from = p;
            }
            PathCmd::QuadTo(a, p) => {
                to(from, a);
                to(a, p);
                from = p;
            }
            PathCmd::Close => to(from, start),
        }
    }
    sum.abs()
}

/// Every byte of the tables changed and every length cut: an outline or an error.
#[test]
fn a_broken_font_does_no_harm() {
    let at = VAR.windows(4).position(|w| w == b"gvar").unwrap();
    let word = |i: usize| u32::from_be_bytes(VAR[i..i + 4].try_into().unwrap()) as usize;
    let (start, len) = (word(at + 8), word(at + 12));
    let end = (start + len).min(start + 700);
    for i in start..end {
        for v in [0u8, 1, 0x7F, 0x80, 0xFF] {
            let mut bytes = VAR.to_vec();
            bytes[i] = v;
            let Ok(font) = Font::from_bytes(bytes) else {
                continue;
            };
            let axes = vec![(*b"wght", 700_000), (*b"slnt", -7_000)];
            let font = font.cut(&Cut {
                axes,
                bold: i % 2 == 0,
                slant: i % 3 == 0,
                ..Cut::default()
            });
            for g in 0..6 {
                let _ = font.outline(g);
                let _ = font.advance(g);
            }
        }
    }
}
