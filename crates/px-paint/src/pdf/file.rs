//! The objects of a PDF file and where they are in it (ISO 32000-1, section 7.5).

use crate::png;

/// A file being written.
pub(super) struct File {
    out: Vec<u8>,
    /// Where each object starts, by its number less one. 0 is not yet.
    at: Vec<usize>,
}

/// `n / d` in decimal, as exact as eight places are.
pub(super) fn part(n: i64, d: i64) -> String {
    const ONE: i128 = 100_000_000;
    let d = i128::from(d.max(1));
    let v = (i128::from(n) * ONE + d / 2).div_euclid(d);
    let (whole, rest) = (v.abs() / ONE, v.abs() % ONE);
    let sign = if v < 0 { "-" } else { "" };
    let text = format!("{sign}{whole}.{rest:08}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Text that is not a name of anything, whatever is in it.
pub(super) fn text(s: &str) -> String {
    let units = std::iter::once(0xFEFF).chain(s.encode_utf16());
    let hex: String = units.map(|u| format!("{u:04X}")).collect();
    format!("<{hex}>")
}

impl File {
    pub fn new() -> Self {
        // The second line says that there are bytes in it which are no text.
        let out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        Self {
            out,
            at: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.out.len()
    }

    /// The number of an object that comes later.
    pub fn reserve(&mut self) -> usize {
        self.at.push(0);
        self.at.len()
    }

    /// Write that object.
    pub fn put(&mut self, number: usize, body: &str) {
        self.start(number);
        self.out.extend_from_slice(body.as_bytes());
        self.out.extend_from_slice(b"\nendobj\n");
    }

    pub fn add(&mut self, body: &str) -> usize {
        let number = self.reserve();
        self.put(number, body);
        number
    }

    /// Bytes, packed. `dict` is what is said of them.
    pub fn stream(&mut self, dict: &str, bytes: &[u8]) -> usize {
        self.packed(dict, &png::zlib(bytes))
    }

    /// The same, of bytes that are packed already.
    pub fn packed(&mut self, dict: &str, bytes: &[u8]) -> usize {
        self.of(dict, "/FlateDecode", bytes)
    }

    /// The same, of bytes that are packed in this way.
    pub fn of(&mut self, dict: &str, how: &str, bytes: &[u8]) -> usize {
        let number = self.reserve();
        self.start(number);
        let long = bytes.len();
        let head = format!("<< {dict} /Filter {how} /Length {long} >>\nstream\n");
        self.out.extend_from_slice(head.as_bytes());
        self.out.extend_from_slice(bytes);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
        number
    }

    fn start(&mut self, number: usize) {
        if let Some(at) = self.at.get_mut(number.wrapping_sub(1)) {
            *at = self.out.len();
        }
        self.out
            .extend_from_slice(format!("{number} 0 obj\n").as_bytes());
    }

    /// The end of it: where everything is.
    pub fn end(mut self, root: usize, info: usize) -> Vec<u8> {
        let from = self.out.len();
        let count = self.at.len() + 1;
        let mut table = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for at in &self.at {
            table.push_str(&format!("{at:010} 00000 n \n"));
        }
        table.push_str(&format!(
            "trailer\n<< /Size {count} /Root {root} 0 R /Info {info} 0 R >>\nstartxref\n{from}\n%%EOF\n"
        ));
        self.out.extend_from_slice(table.as_bytes());
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::part;

    #[test]
    fn numbers_are_written_without_an_exponent() {
        assert_eq!(part(1, 2), "0.5");
        assert_eq!(part(-3, 2), "-1.5");
        assert_eq!(part(7, 1), "7");
        assert_eq!(part(1, 6144), "0.00016276");
        assert_eq!(part(0, 5), "0");
    }
}
