//! JPEG files (ITU-T T.81), written: baseline, with the tables that the standard has as an
//! example, from integers like all that is drawn. Sites make photos smaller with it before
//! they are sent, and photos on paper are kept in it (ADR 094). Reading is `px_image`'s.

/// Parts of the brightness and of the two colours that are kept at quality 50 (Annex K.1).
const BRIGHT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const COLOUR: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// A code: how many of each length, and what they stand for (Annex K.3).
type Code = ([u8; 16], &'static [u8]);

const STEPS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const BRIGHT_FIRST: Code = ([0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], STEPS);
const COLOUR_FIRST: Code = ([0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0], STEPS);
const BRIGHT_REST: Code = (
    [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d],
    &[
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61,
        0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52,
        0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25,
        0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45,
        0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64,
        0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
        0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
        0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
        0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3,
        0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8,
        0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
);
const COLOUR_REST: Code = (
    [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77],
    &[
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61,
        0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33,
        0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18,
        0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44,
        0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63,
        0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
        0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97,
        0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4,
        0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca,
        0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7,
        0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
);

/// Half a cosine of each sixteenth of a half turn, in parts of 8192.
const COS: [i32; 9] = [4096, 4017, 3784, 3406, 2896, 2276, 1567, 799, 0];

/// What each of eight values gives to each of eight waves.
const WAVES: [[i32; 8]; 8] = {
    let mut out = [[0; 8]; 8];
    let mut u = 0;
    while u < 8 {
        let mut x = 0;
        while x < 8 {
            let turn = (2 * x + 1) * u % 32;
            let turn = if turn > 16 { 32 - turn } else { turn };
            out[u][x] = if u == 0 {
                COS[4]
            } else if turn > 8 {
                -COS[16 - turn]
            } else {
                COS[turn]
            };
            x += 1;
        }
        u += 1;
    }
    out
};

/// Where in a block the values are, in the order that they are written in.
const ORDER: [usize; 64] = {
    let mut out = [0; 64];
    let (mut n, mut sum) = (0, 0);
    while sum < 15 {
        let mut k = 0;
        while k <= sum {
            let (row, col) = if sum % 2 == 0 {
                (sum - k, k)
            } else {
                (k, sum - k)
            };
            if row < 8 && col < 8 {
                out[n] = row * 8 + col;
                n += 1;
            }
            k += 1;
        }
        sum += 1;
    }
    out
};

/// The bits for what stands in a code: how they read, and how many they are.
type Bits = [(u16, u8); 256];

fn bits_of((lengths, values): &Code) -> Bits {
    let mut out = [(0, 0); 256];
    let mut values = values.iter();
    let mut next = 0u16;
    for (long, &many) in (1..).zip(lengths) {
        for v in values.by_ref().take(usize::from(many)) {
            out[usize::from(*v)] = (next, long);
            next = next.wrapping_add(1);
        }
        next <<= 1;
    }
    out
}

#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
    held: u32,
    many: u32,
}

impl Out {
    fn part(&mut self, kind: u8, body: &[u8]) {
        self.bytes.extend_from_slice(&[0xff, kind]);
        let long = u16::try_from(body.len() + 2).unwrap_or(u16::MAX);
        self.bytes.extend_from_slice(&long.to_be_bytes());
        self.bytes.extend_from_slice(body);
    }

    /// At most 16 bits.
    fn bits(&mut self, value: u32, many: u32) {
        self.held = (self.held << many) | (value & ((1 << many) - 1));
        self.many += many;
        while self.many >= 8 {
            self.many -= 8;
            let byte = (self.held >> self.many) as u8;
            self.bytes.push(byte);
            if byte == 0xff {
                self.bytes.push(0);
            }
        }
    }

    fn code(&mut self, of: &Bits, value: u8) {
        let (bits, long) = of[usize::from(value)];
        self.bits(bits.into(), long.into());
    }

    /// A number: how long it is goes before it, with the zeros that are before that.
    fn number(&mut self, of: &Bits, zeros: u8, v: i32) {
        let long = (32 - v.unsigned_abs().leading_zeros()) as u8;
        self.code(of, zeros << 4 | long);
        let bits = if v < 0 { v - 1 } else { v };
        self.bits(bits as u32, long.into());
    }
}

/// The waves in 8 by 8 values from -128 to 127, eight times what the standard has them.
fn waves(block: &[i32; 64]) -> [i32; 64] {
    let turn = |of: &[i32; 64], down: u32| {
        let mut out = [0; 64];
        for (row, values) in of.as_chunks::<8>().0.iter().enumerate() {
            for (u, wave) in WAVES.iter().enumerate() {
                let sum: i32 = values.iter().zip(wave).map(|(a, b)| a * b).sum();
                out[u * 8 + row] = (sum + (1 << (down - 1))) >> down;
            }
        }
        out
    };
    // 26 bits come out of two times 8192, and three are left in.
    turn(&turn(block, 9), 14)
}

/// How coarse each wave is kept.
fn parts(of: &[u8; 64], quality: u8) -> [i32; 64] {
    let q = i32::from(quality.clamp(1, 100));
    let by = if q < 50 { 5000 / q } else { 200 - 2 * q };
    of.map(|p| ((i32::from(p) * by + 50) / 100).clamp(1, 255))
}

/// One of the three: what is kept of it, its codes and its last mean.
struct Plane {
    parts: [i32; 64],
    first: Bits,
    rest: Bits,
    mean: i32,
}

impl Plane {
    fn write(&mut self, out: &mut Out, block: &[i32; 64]) {
        let waves = waves(block);
        let kept = |at: usize| {
            let (v, by) = (waves[at], self.parts[at] * 8);
            (v.abs() + by / 2) / by * v.signum()
        };
        let mean = kept(0);
        out.number(&self.first, 0, mean - self.mean);
        self.mean = mean;
        let mut zeros = 0;
        for at in ORDER.iter().skip(1) {
            let v = kept(*at);
            if v == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                out.code(&self.rest, 0xf0);
                zeros -= 16;
            }
            out.number(&self.rest, zeros, v.clamp(-1023, 1023));
            zeros = 0;
        }
        if zeros > 0 {
            out.code(&self.rest, 0);
        }
    }
}

/// Brightness and the two colours of a pixel, each from -128 to 127 (JFIF).
fn planes_of(p: [u8; 4]) -> [i32; 3] {
    // What is not solid is over black (HTML, "serialising bitmaps to a file").
    let over = |v: u8| (i32::from(v) * i32::from(p[3]) + 127) / 255;
    let (r, g, b) = (over(p[0]), over(p[1]), over(p[2]));
    let part = |v: i32| (v + 32768) >> 16;
    [
        part(19595 * r + 38470 * g + 7471 * b) - 128,
        part(-11059 * r - 21709 * g + 32768 * b).min(127),
        part(32768 * r - 27439 * g - 5329 * b).min(127),
    ]
}

/// The pixels, each red, green, blue and how solid it is, as a JPEG file. `quality` is from 1
/// to 100, as others have it. `None` when it can't be one.
#[must_use]
pub fn encode(width: u32, height: u32, rgba: &[u8], quality: u8) -> Option<Vec<u8>> {
    let (w, h) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    let (wide, high) = (usize::from(w), usize::from(h));
    if w == 0 || h == 0 || rgba.len() != wide * high * 4 {
        return None;
    }
    let pixels = rgba.as_chunks::<4>().0;
    // The colours of two by two pixels are one, but for those who want the best.
    let fine = quality >= 95;
    let step = if fine { 1 } else { 2 };
    let mut out = Out::default();
    out.bytes.extend_from_slice(&[0xff, 0xd8]);
    out.part(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    let mut planes = [
        (0, &BRIGHT, &BRIGHT_FIRST, &BRIGHT_REST),
        (1, &COLOUR, &COLOUR_FIRST, &COLOUR_REST),
    ]
    .map(|(n, of, first, rest)| {
        let parts = parts(of, quality);
        let mut body = vec![n];
        body.extend(ORDER.iter().map(|at| parts[*at] as u8));
        out.part(0xdb, &body);
        for (class, code) in [(0, first), (0x10, rest)] {
            let mut body = vec![class | n];
            body.extend_from_slice(&code.0);
            body.extend_from_slice(code.1);
            out.part(0xc4, &body);
        }
        Plane {
            parts,
            first: bits_of(first),
            rest: bits_of(rest),
            mean: 0,
        }
    });
    let ([h1, h2], [w1, w2]) = (h.to_be_bytes(), w.to_be_bytes());
    let both = (step as u8) * 0x11;
    out.part(
        0xc0,
        &[8, h1, h2, w1, w2, 3, 1, both, 0, 2, 0x11, 1, 3, 0x11, 1],
    );
    out.part(0xda, &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);

    let side = 8 * step;
    let [bright, colour] = &mut planes;
    // The third has the codes of the second and a mean of its own.
    let mut means = [0; 2];
    let mut all = vec![[0; 3]; side * side];
    for top in (0..high).step_by(side) {
        for left in (0..wide).step_by(side) {
            for (row, line) in all.chunks_exact_mut(side).enumerate() {
                let start = (top + row).min(high - 1) * wide;
                for (col, slot) in line.iter_mut().enumerate() {
                    *slot = planes_of(pixels[start + (left + col).min(wide - 1)]);
                }
            }
            for part in 0..step * step {
                let (y, x) = (part / step * 8, part % step * 8);
                let block = std::array::from_fn(|i| all[(y + i / 8) * side + x + i % 8][0]);
                bright.write(&mut out, &block);
            }
            for (which, mean) in (1..).zip(&mut means) {
                let block = std::array::from_fn(|i| {
                    let at = |k: usize| {
                        let (y, x) = (i / 8 * step + k / step, i % 8 * step + k % step);
                        all[y * side + x][which]
                    };
                    let many = (step * step) as i32;
                    (0..step * step).map(at).sum::<i32>() / many
                });
                colour.mean = *mean;
                colour.write(&mut out, &block);
                *mean = colour.mean;
            }
        }
    }
    // What is left of a byte is ones.
    out.bits(0x7f, 7);
    out.bytes.extend_from_slice(&[0xff, 0xd9]);
    Some(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far the pixels of a file are from those it was made of: the most, and on average.
    fn off(w: u32, h: u32, rgba: &[u8], quality: u8) -> (u32, u32, usize) {
        let file = encode(w, h, rgba, quality).unwrap();
        let read = px_image::jpeg::decode(&file, &px_image::limits::Limits::default()).unwrap();
        assert_eq!((read.width, read.height), (w, h));
        let far = rgba
            .iter()
            .zip(&read.rgba)
            .map(|(a, b)| u32::from(a.abs_diff(*b)));
        let sum: u32 = far.clone().sum();
        (far.max().unwrap(), sum / (w * h * 3), file.len())
    }

    /// Something like a photo: soft in most places, with an edge.
    fn photo(w: u32, h: u32) -> Vec<u8> {
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let edge = if x * 2 > y + w / 2 { 60 } else { 0 };
                let soft = |a: u32, b: u32| (a * 150 / w + b * 40 / h + edge).min(255) as u8;
                [soft(x, y), soft(y * w / h, x * h / w), soft(w - x, y), 255]
            })
            .collect()
    }

    #[test]
    fn a_file_reads_back_as_what_it_was_made_of() {
        for (w, h) in [(1, 1), (8, 8), (17, 9), (64, 48), (100, 33)] {
            let rgba = photo(w, h);
            let (_, mean, _) = off(w, h, &rgba, 92);
            assert!(mean <= 4, "{w} by {h}: {mean}");
            let (most, mean, _) = off(w, h, &rgba, 100);
            assert!(most <= 8 && mean <= 1, "{w} by {h}: {most} {mean}");
        }
    }

    #[test]
    fn plain_colours_stay_what_they_are() {
        let all: [[u8; 4]; 6] = [
            [255, 255, 255, 255],
            [0, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [18, 140, 60, 255],
            [128, 128, 128, 255],
        ];
        for c in all {
            let (most, ..) = off(20, 20, &c.repeat(400), 92);
            assert!(most <= 3, "{c:?}: {most}");
        }
    }

    #[test]
    fn less_quality_is_a_smaller_file() {
        let rgba = photo(200, 150);
        let [low, high] = [30, 92].map(|q| off(200, 150, &rgba, q).2);
        assert!(low < high && high < 200 * 150 / 2, "{low} {high}");
    }

    #[test]
    fn what_is_not_solid_is_over_black() {
        let file = encode(8, 8, &[200, 100, 50, 0].repeat(64), 92).unwrap();
        let read = px_image::jpeg::decode(&file, &px_image::limits::Limits::default()).unwrap();
        assert!(read.rgba[..3].iter().all(|v| *v < 3));
    }

    #[test]
    fn what_can_be_no_file_is_none() {
        assert_eq!(encode(0, 1, &[], 92), None);
        assert_eq!(encode(2, 2, &[0; 4], 92), None);
        assert_eq!(encode(65536, 1, &vec![0; 65536 * 4], 92), None);
    }

    /// The hardest there is for the codes: every pixel something else.
    #[test]
    fn noise_is_written_as_well() {
        let mut state = 1u32;
        let rgba: Vec<u8> = (0..40 * 40 * 4)
            .map(|i| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                if i % 4 == 3 {
                    255
                } else if state >> 31 == 0 {
                    0
                } else {
                    255
                }
            })
            .collect();
        for q in [1, 50, 100] {
            off(40, 40, &rgba, q);
        }
    }
}
