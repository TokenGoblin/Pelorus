//! Messages of D-Bus as bytes, both ways, by its specification: what is written is made by
//! [`Writer`], and what somebody else has sent is read by [`Reader`], which believes nothing.

/// The longest message that is read or written. The buses allow more; nothing here needs it.
pub const MOST: usize = 32 << 20;
/// How deep a value may be in others.
const DEEPEST: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Call,
    Return,
    Error,
    Signal,
}

/// Whoever sent it does not wait for an answer.
pub const NO_REPLY: u8 = 1;
/// Do not start a program to have it answered.
pub const NO_START: u8 = 2;

/// A message. What it does not say is empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub kind: Kind,
    pub flags: u8,
    pub serial: u32,
    /// Of the call that this answers.
    pub answers: u32,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub error: String,
    pub to: String,
    pub from: String,
    pub signature: String,
    pub body: Vec<u8>,
    /// The bytes of `body` have the largest first.
    pub is_big: bool,
}

impl Message {
    #[must_use]
    pub fn call(to: &str, path: &str, interface: &str, member: &str) -> Message {
        Message {
            to: to.into(),
            path: path.into(),
            interface: interface.into(),
            member: member.into(),
            ..Message::default()
        }
    }

    #[must_use]
    pub fn signal(path: &str, interface: &str, member: &str) -> Message {
        Message {
            kind: Kind::Signal,
            flags: NO_REPLY,
            ..Message::call("", path, interface, member)
        }
    }

    /// The answer to this one, with nothing in it yet.
    #[must_use]
    pub fn answer(&self) -> Message {
        Message {
            kind: Kind::Return,
            flags: NO_REPLY,
            answers: self.serial,
            to: self.from.clone(),
            ..Message::default()
        }
    }

    /// That it cannot be done, and why, by the name that errors have.
    #[must_use]
    pub fn refusal(&self, name: &str) -> Message {
        Message {
            kind: Kind::Error,
            error: format!("org.freedesktop.DBus.Error.{name}"),
            ..self.answer()
        }
    }

    /// With this in it.
    #[must_use]
    pub fn with(mut self, signature: &str, body: impl FnOnce(&mut Writer)) -> Message {
        let mut w = Writer::default();
        body(&mut w);
        self.signature = signature.into();
        self.body = w.bytes;
        self
    }

    #[must_use]
    pub fn read(&self) -> Reader<'_> {
        Reader {
            bytes: &self.body,
            at: 0,
            is_big: self.is_big,
        }
    }

    /// As it goes over the line. `None` when it is longer than may be.
    #[must_use]
    pub fn bytes(&self) -> Option<Vec<u8>> {
        let mut w = Writer::default();
        let kind = match self.kind {
            Kind::Call => 1,
            Kind::Return => 2,
            Kind::Error => 3,
            Kind::Signal => 4,
        };
        w.bytes.extend([b'l', kind, self.flags, 1]);
        w.u32(u32::try_from(self.body.len()).ok()?);
        w.u32(self.serial);
        w.array(8, |w| {
            let mut text = |code: u8, signature: &str, text: &str| {
                if !text.is_empty() {
                    w.pad(8);
                    w.u8(code);
                    w.variant(signature, |w| w.str(text));
                }
            };
            text(1, "o", &self.path);
            text(2, "s", &self.interface);
            text(3, "s", &self.member);
            text(4, "s", &self.error);
            text(6, "s", &self.to);
            text(7, "s", &self.from);
            if self.answers != 0 {
                w.pad(8);
                w.u8(5);
                w.variant("u", |w| w.u32(self.answers));
            }
            if !self.signature.is_empty() {
                w.pad(8);
                w.u8(8);
                w.variant("g", |w| w.signature(&self.signature));
            }
        });
        w.pad(8);
        w.bytes.extend_from_slice(&self.body);
        (w.bytes.len() <= MOST).then_some(w.bytes)
    }
}

/// How many bytes a message has whose first are these, once they say so. `Err` when it is no
/// message, or longer than may be.
pub fn length(head: &[u8]) -> Result<Option<usize>, &'static str> {
    let Some(&first) = head.first() else {
        return Ok(None);
    };
    let is_big = match first {
        b'l' => false,
        b'B' => true,
        _ => return Err("no message"),
    };
    let mut r = Reader {
        bytes: head,
        at: 4,
        is_big,
    };
    let (Some(body), Some(_), Some(fields)) = (r.u32(), r.u32(), r.u32()) else {
        return Ok(None);
    };
    let (body, fields) = (body as usize, fields as usize);
    if body > MOST || fields > MOST {
        return Err("a message that is too long");
    }
    let all = (16 + fields).next_multiple_of(8) + body;
    if all > MOST {
        return Err("a message that is too long");
    }
    Ok(Some(all))
}

/// The message that these bytes are, all of them.
#[must_use]
pub fn message(bytes: &[u8]) -> Option<Message> {
    let is_big = bytes.first() == Some(&b'B');
    let mut r = Reader {
        bytes,
        at: 1,
        is_big,
    };
    let kind = match r.u8()? {
        1 => Kind::Call,
        2 => Kind::Return,
        3 => Kind::Error,
        4 => Kind::Signal,
        _ => return None,
    };
    let mut m = Message {
        kind,
        flags: r.u8()?,
        is_big,
        ..Message::default()
    };
    let (_version, length) = (r.u8()?, r.u32()?);
    m.serial = r.u32()?;
    let end = r.array(8)?;
    while r.at < end {
        r.pad(8)?;
        let code = r.u8()?;
        let signature = r.signature()?;
        let into = match (code, signature) {
            (1, "o") => &mut m.path,
            (2, "s") => &mut m.interface,
            (3, "s") => &mut m.member,
            (4, "s") => &mut m.error,
            (6, "s") => &mut m.to,
            (7, "s") => &mut m.from,
            (5, "u") => {
                m.answers = r.u32()?;
                continue;
            }
            (8, "g") => {
                m.signature = r.signature()?.to_owned();
                continue;
            }
            _ => {
                r.skip(signature)?;
                continue;
            }
        };
        *into = r.str()?.to_owned();
    }
    r.pad(8)?;
    let body = bytes.get(r.at..)?;
    if body.len() != length as usize {
        return None;
    }
    m.body = body.to_vec();
    Some(m)
}

/// What is in a message, being written.
#[derive(Debug, Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
}

impl Writer {
    pub fn pad(&mut self, to: usize) {
        self.bytes
            .resize(self.bytes.len().next_multiple_of(to.max(1)), 0);
    }

    pub fn u8(&mut self, n: u8) {
        self.bytes.push(n);
    }

    pub fn u32(&mut self, n: u32) {
        self.pad(4);
        self.bytes.extend(n.to_le_bytes());
    }

    pub fn i32(&mut self, n: i32) {
        self.pad(4);
        self.bytes.extend(n.to_le_bytes());
    }

    pub fn bool(&mut self, is: bool) {
        self.u32(u32::from(is));
    }

    pub fn f64(&mut self, n: f64) {
        self.pad(8);
        self.bytes.extend(n.to_le_bytes());
    }

    /// A text, or a path. There is no zero in either.
    pub fn str(&mut self, text: &str) {
        let from = self.bytes.len().next_multiple_of(4) + 4;
        self.u32(0);
        self.bytes.extend(text.bytes().filter(|b| *b != 0));
        self.put_length(from - 4, from);
        self.bytes.push(0);
    }

    pub fn signature(&mut self, text: &str) {
        self.bytes.push(u8::try_from(text.len()).unwrap_or(0));
        self.bytes.extend(text.bytes());
        self.bytes.push(0);
    }

    fn put_length(&mut self, at: usize, from: usize) {
        let length = self.bytes.len().saturating_sub(from);
        let length = u32::try_from(length).unwrap_or(u32::MAX);
        if let Some(place) = self.bytes.get_mut(at..at + 4) {
            place.copy_from_slice(&length.to_le_bytes());
        }
    }

    /// Any number of values, each of which begins at a multiple of `align`.
    pub fn array(&mut self, align: usize, each: impl FnOnce(&mut Writer)) {
        self.u32(0);
        let at = self.bytes.len() - 4;
        self.pad(align);
        let from = self.bytes.len();
        each(self);
        self.put_length(at, from);
    }

    /// Some values as one.
    pub fn group(&mut self, values: impl FnOnce(&mut Writer)) {
        self.pad(8);
        values(self);
    }

    pub fn variant(&mut self, signature: &str, value: impl FnOnce(&mut Writer)) {
        self.signature(signature);
        value(self);
    }
}

/// What is in a message, being read. Each step says `None` when it is not what is there.
#[derive(Clone, Debug)]
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    is_big: bool,
}

impl<'a> Reader<'a> {
    fn pad(&mut self, to: usize) -> Option<()> {
        let at = self.at.checked_next_multiple_of(to)?;
        self.at = at;
        (at <= self.bytes.len()).then_some(())
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let taken = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }

    fn take4(&mut self) -> Option<[u8; 4]> {
        self.pad(4)?;
        let mut four: [u8; 4] = self.take(4)?.try_into().ok()?;
        if self.is_big {
            four.reverse();
        }
        Some(four)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.take4().map(u32::from_le_bytes)
    }

    pub fn i32(&mut self) -> Option<i32> {
        self.take4().map(i32::from_le_bytes)
    }

    pub fn bool(&mut self) -> Option<bool> {
        match self.u32()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub fn f64(&mut self) -> Option<f64> {
        self.pad(8)?;
        let mut eight: [u8; 8] = self.take(8)?.try_into().ok()?;
        if self.is_big {
            eight.reverse();
        }
        Some(f64::from_le_bytes(eight))
    }

    /// A text, or a path.
    pub fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        self.text(n)
    }

    pub fn signature(&mut self) -> Option<&'a str> {
        let n = usize::from(self.u8()?);
        self.text(n)
    }

    fn text(&mut self, n: usize) -> Option<&'a str> {
        let text = std::str::from_utf8(self.take(n)?).ok()?;
        (self.u8()? == 0 && !text.contains('\0')).then_some(text)
    }

    /// Where the array ends that begins here.
    pub fn array(&mut self, align: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        self.pad(align)?;
        let end = self.at.checked_add(n)?;
        (end <= self.bytes.len()).then_some(end)
    }

    /// Every value of an array, by `each`.
    pub fn each<T>(
        &mut self,
        align: usize,
        mut each: impl FnMut(&mut Reader<'a>) -> Option<T>,
    ) -> Option<Vec<T>> {
        let end = self.array(align)?;
        let mut all = Vec::new();
        while self.at < end {
            let before = self.at;
            all.push(each(self)?);
            // One that is nothing long would go on for ever.
            if self.at <= before {
                return None;
            }
        }
        (self.at == end).then_some(all)
    }

    /// To where a group begins.
    pub fn group(&mut self) -> Option<()> {
        self.pad(8)
    }

    /// Past values of these types.
    pub fn skip(&mut self, signature: &str) -> Option<()> {
        let mut types = signature.as_bytes();
        while !types.is_empty() {
            types = self.past(types, 0)?;
        }
        Some(())
    }

    #[must_use]
    pub fn is_over(&self) -> bool {
        self.at == self.bytes.len()
    }

    /// Past a value of the first of these types. The rest of them.
    fn past<'s>(&mut self, types: &'s [u8], deep: usize) -> Option<&'s [u8]> {
        if deep > DEEPEST {
            return None;
        }
        let (first, rest) = types.split_first()?;
        match first {
            b'y' => {
                self.u8()?;
            }
            b'n' | b'q' => {
                self.pad(2)?;
                self.take(2)?;
            }
            b'b' => {
                self.bool()?;
            }
            b'i' | b'u' | b'h' => {
                self.u32()?;
            }
            b'x' | b't' | b'd' => {
                self.pad(8)?;
                self.take(8)?;
            }
            b's' | b'o' => {
                self.str()?;
            }
            b'g' => {
                self.signature()?;
            }
            b'v' => {
                let inner = self.signature()?;
                let left = self.past(inner.as_bytes(), deep + 1)?;
                if !left.is_empty() {
                    return None;
                }
            }
            b'a' => {
                let align = match rest.first()? {
                    b'y' | b'g' | b'v' => 1,
                    b'n' | b'q' => 2,
                    b'x' | b't' | b'd' | b'(' | b'{' => 8,
                    _ => 4,
                };
                let end = self.array(align)?;
                while self.at < end {
                    let before = self.at;
                    self.past(rest, deep + 1)?;
                    if self.at <= before {
                        return None;
                    }
                }
                return (self.at == end).then(|| one(rest, deep + 1))?;
            }
            b'(' | b'{' => {
                self.pad(8)?;
                let mut rest = rest;
                loop {
                    match rest.split_first()? {
                        (b')' | b'}', after) => return Some(after),
                        _ => rest = self.past(rest, deep + 1)?,
                    }
                }
            }
            _ => return None,
        }
        Some(rest)
    }
}

/// What comes after the first of these types.
fn one(types: &[u8], deep: usize) -> Option<&[u8]> {
    if deep > DEEPEST {
        return None;
    }
    let (first, mut rest) = types.split_first()?;
    match first {
        b'a' => one(rest, deep + 1),
        b'(' | b'{' => loop {
            match rest.split_first()? {
                (b')' | b'}', after) => return Some(after),
                _ => rest = one(rest, deep + 1)?,
            }
        },
        b')' | b'}' => None,
        _ => Some(rest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Message {
        Message {
            serial: 7,
            answers: 3,
            from: ":1.5".into(),
            error: "org.a.Bad".into(),
            ..Message::call("org.a.B", "/org/a", "org.a.B", "Do")
        }
        .with("ya(so)a{sv}dbai", |w| {
            w.u8(9);
            w.array(8, |w| {
                for name in ["one", "tw\0o"] {
                    w.group(|w| {
                        w.str(name);
                        w.str("/a");
                    });
                }
            });
            w.array(8, |w| {
                w.group(|w| {
                    w.str("key");
                    w.variant("(iv)", |w| {
                        w.group(|w| {
                            w.i32(-5);
                            w.variant("s", |w| w.str("in"));
                        });
                    });
                });
            });
            w.f64(1.5);
            w.bool(true);
            w.array(4, |_| {});
        })
    }

    #[test]
    fn a_message_is_read_as_it_was_written() {
        let m = some();
        let bytes = m.bytes().unwrap();
        assert_eq!(length(&bytes), Ok(Some(bytes.len())));
        let back = message(&bytes).unwrap();
        assert_eq!(back, m);
        let mut r = back.read();
        assert_eq!(r.u8(), Some(9));
        let pair = |r: &mut Reader<'_>| {
            r.group()?;
            Some((r.str()?.to_owned(), r.str()?.to_owned()))
        };
        let pairs = r.each(8, pair).unwrap();
        assert_eq!(
            pairs,
            [("one".into(), "/a".into()), ("two".into(), "/a".into())]
        );
        r.skip("a{sv}").unwrap();
        assert_eq!((r.f64(), r.bool()), (Some(1.5), Some(true)));
        assert_eq!(r.each(4, Reader::i32), Some(vec![]));
        assert!(r.is_over());
        let mut all = back.read();
        all.skip(&m.signature).unwrap();
        assert!(all.is_over());
    }

    #[test]
    fn the_largest_byte_may_come_first() {
        let head = b"B\x04\0\x01\0\0\0\x04\0\0\0\x02\0\0\0\x07";
        let fields = b"\x08\x01g\0\x01u\0\0";
        let bytes = [&head[..], &fields[..], &[0, 0, 1, 2]].concat();
        assert_eq!(length(&bytes), Ok(Some(28)));
        let m = message(&bytes).unwrap();
        assert_eq!((m.kind, m.serial), (Kind::Signal, 2));
        assert_eq!(m.read().u32(), Some(0x0102));
    }

    #[test]
    fn what_is_cut_short_or_spoilt_is_no_message_and_no_harm() {
        let bytes = some().bytes().unwrap();
        for n in 0..bytes.len() {
            assert_eq!(message(&bytes[..n]), None, "{n}");
            for with in [0, 1, 0x7f, 0xff] {
                let mut spoilt = bytes.clone();
                spoilt[n] = with;
                let _ = length(&spoilt);
                if let Some(m) = message(&spoilt) {
                    let mut r = m.read();
                    let _ = r.skip(&m.signature);
                    let _ = r.each(1, |r| r.skip("v"));
                }
            }
        }
        let mut long = bytes;
        long[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(length(&long).is_err());
        assert!(length(b"GET / HTTP/1.1\r\n").is_err());
        assert_eq!(length(b"l"), Ok(None));
    }

    #[test]
    fn types_that_are_in_each_other_have_an_end() {
        let m = Message::default().with("v", |w| {
            for _ in 0..200 {
                w.signature("v");
            }
        });
        assert_eq!(m.read().skip("v"), None);
        let deep = "a".repeat(300);
        assert_eq!(m.read().skip(&deep), None);
        assert_eq!(m.read().skip("(i"), None);
        assert_eq!(m.read().skip(")"), None);
        assert_eq!(m.read().skip("z"), None);
    }
}
