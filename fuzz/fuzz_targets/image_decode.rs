#![no_main]

//! Untrusted image bytes through every decoder (Phase 15, §4.3, §10).
//!
//! The target sniffs the format from the magic bytes and decodes with limits
//! small enough to keep each execution fast. Whatever the bytes: decoding must
//! return `Ok` or `Err` without panicking or allocating beyond the limits, an
//! `Ok` result must be internally consistent (buffer length equals
//! `width * height * 4`, within the pixel cap, frame count within the cap), and
//! decoding the same bytes twice must give the same result (determinism). A
//! second pass tries the bytes behind each other format's magic so a decoder is
//! reached even when the corpus entry starts with another format's header.
//!
//! Seeds: the fixtures under `crates/px-image/tests/fixtures`.

use libfuzzer_sys::fuzz_target;
use px_image::svg::{Builder, Document, Lettering, Letters, Step, Written};
use px_image::{Decoded, Format, Image, Limits, decode, sniff};

const LIMITS: Limits = Limits {
    max_pixels: 1 << 22,
    max_frames: 64,
    max_total_bytes: 64 << 20,
};

const MAGICS: [&[u8]; 8] = [
    &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
    b"GIF89a",
    &[0xFF, 0xD8, 0xFF],
    b"BM",
    &[0, 0, 1, 0],
    b"RIFF\0\0\0\0WEBPVP8L\xff\xff\0\0\x2f",
    b"RIFF\0\0\0\0WEBPVP8 \xff\xff\0\0",
    // Static SVG (ADR 049): the parser, style, path and raster code.
    b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>",
];

fn consistent(i: &Image) {
    assert!(i.width > 0 && i.height > 0);
    assert!(u64::from(i.width) * u64::from(i.height) <= LIMITS.max_pixels);
    assert_eq!(i.rgba.len(), i.width as usize * i.height as usize * 4);
}

/// Letters that are strokes, for the words in an SVG.
struct Strokes;

impl Letters for Strokes {
    fn write(&self, words: &str, how: &Lettering, spacing: i64) -> Option<Written> {
        let mut out = Written::default();
        for c in words.chars() {
            let (x, up) = (out.advance, i64::from(u32::from(c) % 7) << 14);
            out.steps.push(Step::Move(x, 0));
            let by = i64::from(how.weight) << 5;
            out.steps
                .push(Step::Curve([x, -up], [x + by, -up], [x + by, 0]));
            out.steps.push(Step::Close);
            out.advance = x.saturating_add(1 << 15).saturating_add(spacing);
        }
        (!how.family.contains('?')).then_some(out)
    }
}

fn words(bytes: &[u8]) {
    let Ok(doc) = Document::parse(bytes) else {
        return;
    };
    let drawn = || doc.render_written(64, 48, [1, 2, 3, 255], &LIMITS, Some(&Strokes));
    let first = drawn();
    if let Ok(i) = &first {
        consistent(i);
    }
    assert_eq!(first, drawn());
    lent(&doc);
}

/// A part of it in another document, as a page has it (ADR 098).
fn lent(doc: &Document) {
    for id in ["a", ""] {
        let mut to = Builder::new();
        let show = vec![("href".to_owned(), format!("#\u{1}{id}"))];
        let made = (to.open("svg", false, Vec::new()))
            .and_then(|()| to.open("use", false, show))
            .and_then(|()| {
                to.close();
                doc.lend(id, "\u{1}", &mut to)
            });
        if made.is_ok() {
            to.close();
            let whole = Document::from_builder(to).expect("each that was opened is closed");
            if let Ok(i) = whole.render(16, 16, [1, 2, 3, 255], &LIMITS) {
                consistent(&i);
            }
        }
    }
}

fn run(bytes: &[u8]) {
    if sniff(bytes) == Some(Format::Svg) {
        words(bytes);
    }
    let first = decode(bytes, &LIMITS);
    if let Ok(d) = &first {
        match d {
            Decoded::Still(i) => consistent(i),
            Decoded::Animated(a) => {
                assert!(!a.frames.is_empty() && a.frames.len() <= LIMITS.max_frames);
                for f in &a.frames {
                    consistent(&f.image);
                    assert_eq!((f.image.width, f.image.height), (a.width, a.height));
                }
            }
        }
    }
    assert_eq!(first, decode(bytes, &LIMITS));
}

fuzz_target!(|data: &[u8]| {
    run(data);
    if sniff(data).is_none() {
        // Reach each decoder with the raw bytes behind its magic.
        for magic in MAGICS {
            let mut v = magic.to_vec();
            v.extend_from_slice(data);
            run(&v);
        }
    }
});
