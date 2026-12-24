//! The pictures of a file. What is drawn with the same pixels twice is in it once.

use std::collections::HashMap;
use std::sync::Arc;

use crate::display_list::{ImageData, ImageFilter};
use crate::png;

use super::file::File;

/// Pixels, each red, green, blue and how solid it is.
type Pixels = (u32, u32, Vec<u8>);

#[derive(Default)]
pub(super) struct Pictures {
    /// By what they are, for those that a page has.
    known: HashMap<(usize, u32, u32), Option<usize>>,
    /// By their pixels.
    drawn: HashMap<Pixels, usize>,
    /// The numbers of all.
    pub numbers: Vec<usize>,
}

impl Pictures {
    /// The number of a picture that is drawn this large, in pixels of the page.
    pub fn of(
        &mut self,
        file: &mut File,
        image: &Arc<ImageData>,
        size: (u32, u32),
    ) -> Option<usize> {
        // One that has more pixels than the page shows is no better for them.
        let less = image.width > size.0 + size.0 / 2 && image.height > size.1 + size.1 / 2;
        let size = if less {
            size
        } else {
            (image.width, image.height)
        };
        let key = (Arc::as_ptr(image) as usize, size.0, size.1);
        if let Some(known) = self.known.get(&key) {
            return *known;
        }
        let number = if less {
            let (w, h) = size;
            let px = crate::image::scale(image, w, h, (0, w), (0, h), ImageFilter::Smooth);
            let rgba = px.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
            self.add(file, (w, h, rgba))
        } else {
            self.add(file, (image.width, image.height, image.rgba.clone()))
        };
        self.known.insert(key, number);
        number
    }

    /// The number of one with these pixels.
    pub fn add(&mut self, file: &mut File, (w, h, rgba): Pixels) -> Option<usize> {
        let pixels = u64::from(w) * u64::from(h);
        if pixels == 0 || pixels * 4 != rgba.len() as u64 {
            return None;
        }
        let of = (w, h, rgba);
        if let Some(number) = self.drawn.get(&of) {
            return Some(*number);
        }
        let all = of.2.as_chunks::<4>().0;
        if all.iter().all(|p| p[3] == 0) {
            return None;
        }
        let solid = if all.iter().any(|p| p[3] < 255) {
            let solid: Vec<u8> = all.iter().map(|p| p[3]).collect();
            let number = file.packed(&said(w, h, 1), &png::filtered(w as usize, 1, &solid));
            format!(" /SMask {number} 0 R")
        } else {
            String::new()
        };
        let colours: Vec<u8> = all.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let packed = png::filtered(w as usize * 3, 3, &colours);
        let number = file.packed(&(said(w, h, 3) + &solid), &packed);
        self.numbers.push(number);
        self.drawn.insert(of, number);
        Some(number)
    }
}

fn said(w: u32, h: u32, colours: usize) -> String {
    let space = if colours == 1 {
        "/DeviceGray"
    } else {
        "/DeviceRGB"
    };
    format!(
        "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {space} \
         /BitsPerComponent 8 /DecodeParms << /Predictor 15 /Colors {colours} /Columns {w} >>"
    )
}
