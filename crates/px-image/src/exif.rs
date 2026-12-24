//! Which way up a photo is. A phone keeps the picture as its sensor lies and says beside it
//! (EXIF, `Orientation`) how it was held. Nothing else is read of what is written there:
//! where and when it was taken is nobody's business here.

use crate::limits::Budget;
use crate::{DecodeError, Image};

/// What `Orientation` can say, in its numbers from 2 to 8. One, the picture as it is, is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    /// The rows of the file are columns of the picture.
    sideways: bool,
    /// Its rows begin at the right, once that is done, and its first row is at the bottom.
    from_right: bool,
    from_bottom: bool,
}

/// What a segment `APP1` says, if that is what it is about.
pub fn turn_of(segment: &[u8]) -> Option<Turn> {
    let tiff = segment.strip_prefix(b"Exif\0\0")?;
    let little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let two = |i: usize| -> Option<u16> {
        let b = <[u8; 2]>::try_from(tiff.get(i..i.checked_add(2)?)?).ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let four = |i: usize| -> Option<usize> {
        let (a, b) = (usize::from(two(i)?), usize::from(two(i.checked_add(2)?)?));
        Some(if little { b << 16 | a } else { a << 16 | b })
    };
    let list = four(4)?;
    let entries = (0..usize::from(two(list)?)).map(|n| list + 2 + n * 12);
    // The tag, the type (a number of two bytes), how many, and the value itself.
    let is = |at: &usize| two(*at) == Some(0x0112) && two(at + 2) == Some(3);
    let at = entries.take_while(|at| two(*at).is_some()).find(is)?;
    let (sideways, from_right, from_bottom) = match two(at + 8)? {
        2 => (false, true, false),
        3 => (false, true, true),
        4 => (false, false, true),
        5 => (true, false, false),
        6 => (true, true, false),
        7 => (true, true, true),
        8 => (true, false, true),
        _ => return None,
    };
    Some(Turn {
        sideways,
        from_right,
        from_bottom,
    })
}

impl Turn {
    /// The picture as it was seen.
    pub(crate) fn apply(self, image: Image, budget: &mut Budget) -> Result<Image, DecodeError> {
        let (w, h) = (image.width as usize, image.height as usize);
        let mut rgba = budget.zeroed(image.rgba.len())?;
        let from = image.rgba.as_chunks::<4>().0;
        let across = if self.sideways { h } else { w }.max(1);
        let down = if self.sideways { w } else { h };
        for (y, row) in rgba.chunks_exact_mut(across * 4).enumerate() {
            let y = if self.from_bottom { down - 1 - y } else { y };
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = if self.from_right { across - 1 - x } else { x };
                let at = if self.sideways { x * w + y } else { y * w + x };
                *px = from.get(at).copied().unwrap_or_default();
            }
        }
        let (width, height) = if self.sideways {
            (image.height, image.width)
        } else {
            (image.width, image.height)
        };
        Ok(Image {
            width,
            height,
            rgba,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;

    fn segment(little: bool, orientation: u16) -> Vec<u8> {
        let two = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let four = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let mut out = b"Exif\0\0".to_vec();
        out.extend(if little { b"II*\0" } else { b"MM\0*" });
        out.extend(four(8));
        out.extend(two(2));
        // Something else first: 0x010F, text.
        for (tag, kind, value) in [(0x010F, 2, 7), (0x0112, 3, orientation)] {
            out.extend(two(tag));
            out.extend(two(kind));
            out.extend(four(1));
            out.extend(two(value));
            out.extend([0, 0]);
        }
        out.extend(four(0));
        out
    }

    #[test]
    fn a_photo_is_seen_as_it_was_taken() {
        // An F, three wide and five high, once it is the right way up.
        let right = ["###", "#..", "##.", "#..", "#.."];
        let as_stored: [(u16, &[&str]); 8] = [
            (1, &right),
            (2, &["###", "..#", ".##", "..#", "..#"]),
            (3, &["..#", "..#", ".##", "..#", "###"]),
            (4, &["#..", "#..", "##.", "#..", "###"]),
            (5, &["#####", "#.#..", "#...."]),
            (6, &["#....", "#.#..", "#####"]),
            (7, &["....#", "..#.#", "#####"]),
            (8, &["#####", "..#.#", "....#"]),
        ];
        for little in [true, false] {
            for (orientation, rows) in as_stored {
                let of = |rows: &[&str]| Image {
                    width: rows[0].len() as u32,
                    height: rows.len() as u32,
                    rgba: rows.concat().bytes().flat_map(|b| [b; 4]).collect(),
                };
                let turn = turn_of(&segment(little, orientation));
                let limits = Limits::default();
                let seen = match turn {
                    Some(t) => t.apply(of(rows), &mut Budget::new(&limits)).unwrap(),
                    None => of(rows),
                };
                let right = of(&right);
                assert_eq!((seen.width, seen.height), (3, 5), "{orientation}");
                assert_eq!(seen.rgba, right.rgba, "{orientation}");
                assert_eq!(turn.is_some(), orientation != 1);
            }
        }
    }

    #[test]
    fn what_is_cut_or_wrong_says_nothing() {
        let whole = segment(true, 6);
        for n in 0..38 {
            assert_eq!(turn_of(&whole[..n]), None, "{n}");
        }
        assert_eq!(turn_of(&segment(false, 9)), None);
        assert_eq!(turn_of(&segment(false, 0)), None);
        let mut far = whole;
        far[10..14].fill(0xFF);
        assert_eq!(turn_of(&far), None);
    }
}
