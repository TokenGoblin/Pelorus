//! WebP tests. Fixtures under tests/fixtures/webp (see PROVENANCE.txt): the expected
//! hashes are of what libwebp decodes, through Pillow. Hand-built streams carry
//! hand-derived expectations.
#![cfg(test)]

mod common;
use common::*;
use px_image::{DecodeError, Decoded, Limits, webp};

fn dec(d: &[u8], l: &Limits) -> Result<Decoded, DecodeError> {
    webp::decode(d, l)
}

fn fixtures() -> Vec<(Entry, Vec<u8>)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/webp");
    let m = std::fs::read_to_string(format!("{dir}/MANIFEST")).unwrap();
    parse_manifest(&m)
        .into_iter()
        .map(|e| {
            let b = std::fs::read(format!("{dir}/{}", e.name)).unwrap();
            (e, b)
        })
        .collect()
}

fn fixture(name: &str) -> Vec<u8> {
    let found = fixtures().into_iter().find(|(e, _)| e.name == name);
    found.unwrap().1
}

#[test]
fn every_fixture_is_what_libwebp_makes_of_it() {
    let fx = fixtures();
    assert_eq!(fx.len(), 38);
    for (e, bytes) in &fx {
        let d = dec(bytes, &Limits::default()).unwrap_or_else(|err| panic!("{}: {err}", e.name));
        assert_eq!(dims(&d), (e.width, e.height, e.frames), "{}", e.name);
        assert_eq!(hex(&sha256(&all_rgba(&d))), e.sha, "{}", e.name);
        if let Decoded::Animated(a) = &d {
            assert_eq!(a.loop_count, e.plays, "{}", e.name);
            let delays: Vec<u32> = a.frames.iter().map(|f| f.delay_ms).collect();
            assert_eq!(delays, e.delays, "{}", e.name);
        }
    }
}

/// A file of these chunks.
fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (name, data) in chunks {
        body.extend(*name);
        body.extend((data.len() as u32).to_le_bytes());
        body.extend(*data);
        body.extend(vec![0; data.len() & 1]);
    }
    let mut out = b"RIFF".to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

/// Bits, the lowest of each byte first.
#[derive(Default)]
struct Bits(Vec<u8>, usize);

impl Bits {
    fn put(mut self, v: u32, n: usize) -> Self {
        for i in 0..n {
            if self.1.is_multiple_of(8) {
                self.0.push(0);
            }
            *self.0.last_mut().unwrap() |= ((u64::from(v) >> i & 1) as u8) << (self.1 % 8);
            self.1 += 1;
        }
        self
    }

    /// The header of a lossless picture.
    fn lossless(w: u32, h: u32, alpha: bool) -> Self {
        Bits::default()
            .put(0x2f, 8)
            .put(w - 1, 14)
            .put(h - 1, 14)
            .put(u32::from(alpha), 1)
            .put(0, 3)
    }

    /// A code with one symbol, which then takes no bits.
    fn only(self, symbol: u32) -> Self {
        self.put(1, 1).put(0, 1).put(1, 1).put(symbol, 8)
    }
}

fn first(d: &Decoded) -> &[u8] {
    &d.first_image().unwrap().rgba
}

#[test]
fn a_picture_of_one_color_is_read_from_its_codes() {
    // No transform, no cache, no second set of codes; green, red, blue, alpha, distance.
    let picture = |alpha| {
        Bits::lossless(3, 2, alpha)
            .put(0, 1)
            .put(0, 1)
            .put(0, 1)
            .only(10)
            .only(20)
            .only(30)
            .only(40)
            .only(0)
            .0
    };
    let d = dec(&riff(&[(b"VP8L", &picture(true))]), &Limits::default()).unwrap();
    assert_eq!(dims(&d), (3, 2, 1));
    assert_eq!(first(&d), [20, 10, 30, 40].repeat(6));
    // The header says that all of it is seen, whatever the pixels say.
    let d = dec(&riff(&[(b"VP8L", &picture(false))]), &Limits::default()).unwrap();
    assert_eq!(first(&d), [20, 10, 30, 255].repeat(6));
}

#[test]
fn what_is_not_a_picture_is_refused() {
    let l = Limits::default();
    let bad = |m| Err(DecodeError::Malformed(m));
    let none = || Bits::lossless(1, 1, true).put(0, 1);
    let of = |b: Bits| dec(&riff(&[(b"VP8L", &b.0)]), &l);

    // The same transform twice: green added to the others.
    let twice = Bits::lossless(1, 1, true)
        .put(1, 1)
        .put(2, 2)
        .put(1, 1)
        .put(2, 2)
        .put(0, 30);
    assert_eq!(of(twice), bad("WebP transform twice"));
    // A cache of zero bits, and of twelve.
    for n in [0, 12] {
        let b = none().put(1, 1).put(n, 4).put(0, 40);
        assert_eq!(of(b), bad("WebP colour cache"));
    }
    // Two codes of one bit and a third: more than there are.
    let b = none()
        .put(0, 2)
        .put(0, 1)
        .put(0, 4)
        .put(1, 3)
        .put(1, 3)
        .put(1, 3)
        .put(0, 60);
    assert_eq!(of(b), bad("WebP prefix code"));
    // Lossless of a later version, and not lossless at all.
    let mut later = Bits::lossless(1, 1, true).0;
    later[4] |= 0x20;
    assert_eq!(
        dec(&riff(&[(b"VP8L", &later)]), &l),
        Err(DecodeError::Unsupported("WebP lossless version"))
    );
    assert_eq!(
        dec(&riff(&[(b"VP8L", &[0; 9])]), &l),
        bad("WebP lossless mark")
    );
    assert_eq!(
        dec(&riff(&[(b"VP8 ", &[1; 12])]), &l),
        bad("WebP without a key frame")
    );
    assert_eq!(
        dec(&riff(&[(b"VP8 ", &[0; 12])]), &l),
        bad("WebP lossy mark")
    );
    // Nothing that is a picture.
    assert_eq!(
        dec(&riff(&[(b"EXIF", b"abc")]), &l),
        Err(DecodeError::Truncated)
    );
}

#[test]
fn a_canvas_holds_its_picture_and_its_frames() {
    let l = Limits::default();
    let still = fixture("lossless_1x1.webp");
    let chunk = &still[20..];
    let head = |flags: u8, w: u8, h: u8| [flags, 0, 0, 0, w - 1, 0, 0, h - 1, 0, 0];
    let ok = riff(&[(b"VP8X", &head(0, 1, 1)), (b"ICCP", b"x"), (b"VP8L", chunk)]);
    assert!(dec(&ok, &l).is_ok());
    let wider = riff(&[(b"VP8X", &head(0, 2, 1)), (b"VP8L", chunk)]);
    assert_eq!(
        dec(&wider, &l),
        Err(DecodeError::Malformed("WebP canvas of another size"))
    );

    // One pixel, at (2, 0) of a canvas of 3x1, drawn over what is there or not.
    let frame = |x: u8, flags: u8| {
        let mut f = vec![x / 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, flags];
        f.extend(b"VP8L");
        f.extend((chunk.len() as u32).to_le_bytes());
        f.extend(chunk);
        f
    };
    let anim = [255, 255, 255, 255, 0, 0];
    let file = |a: &[u8], b: &[u8]| {
        riff(&[
            (b"VP8X", &head(2, 3, 1)),
            (b"ANIM", &anim),
            (b"ANMF", a),
            (b"ANMF", b),
        ])
    };
    // The first is taken away before the second.
    let Decoded::Animated(a) = dec(&file(&frame(2, 1), &frame(0, 0)), &l).unwrap() else {
        panic!("an animation");
    };
    let pixel: [u8; 4] = first(&dec(&still, &l).unwrap()).try_into().unwrap();
    assert_eq!(a.frames[0].image.rgba, [[0; 4], [0; 4], pixel].concat());
    assert_eq!(a.frames[1].image.rgba, [pixel, [0; 4], [0; 4]].concat());
    assert_eq!((a.loop_count, a.frames[0].delay_ms), (0, 9));
    assert_eq!(
        dec(&file(&frame(2, 0), &frame(4, 0)), &l),
        Err(DecodeError::Malformed("WebP frame off its canvas"))
    );
    // One that breaks off in its second frame shows the first.
    let cut = file(&frame(2, 0), &frame(0, 0));
    let Decoded::Animated(a) = dec(&cut[..cut.len() - chunk.len() - 4], &l).unwrap() else {
        panic!("an animation");
    };
    assert_eq!(a.frames.len(), 1);
}

#[test]
fn sizes_are_held_to_the_limits_before_anything_is_made() {
    // 16384 pixels each way, said by a header with nothing behind it.
    let huge = riff(&[(b"VP8L", &Bits::lossless(16384, 16384, true).0)]);
    let limit = Err(DecodeError::LimitExceeded("pixels"));
    assert_eq!(dec(&huge, &Limits::default()), limit);
    let lossy = [0, 0, 0, 0x9d, 1, 0x2a, 0xff, 0x3f, 0xff, 0x3f];
    assert_eq!(dec(&riff(&[(b"VP8 ", &lossy)]), &Limits::default()), limit);
    let empty = [0, 0, 0, 0x9d, 1, 0x2a, 0, 0, 1, 0];
    assert_eq!(
        dec(&riff(&[(b"VP8 ", &empty)]), &Limits::default()),
        Err(DecodeError::BadDimensions)
    );
    let tight = Limits {
        max_total_bytes: 20_000,
        ..Limits::default()
    };
    for name in [
        "lossless_large.webp",
        "lossy_eight_parts.webp",
        "anim_lossy.webp",
    ] {
        let got = dec(&fixture(name), &tight);
        assert!(
            matches!(got, Err(DecodeError::LimitExceeded(_))),
            "{name}: {got:?}"
        );
    }
}

#[test]
fn damaged_files_are_an_error_or_a_picture_and_never_a_panic() {
    let l = Limits {
        max_pixels: 1 << 16,
        max_frames: 16,
        max_total_bytes: 8 << 20,
    };
    for (e, bytes) in fixtures().iter().filter(|(_, b)| b.len() < 1200) {
        for n in 0..bytes.len() {
            let _ = dec(&bytes[..n], &l);
        }
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..300 {
            let mut b = bytes.clone();
            for _ in 0..3 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let at = 12 + (seed >> 8) as usize % (b.len() - 12);
                b[at] = seed as u8;
            }
            if let Ok(d) = dec(&b, &l) {
                let (w, h, n) = dims(&d);
                let all = w as usize * h as usize * 4 * n;
                assert_eq!(all_rgba(&d).len(), all, "{}", e.name);
            }
        }
    }
}
