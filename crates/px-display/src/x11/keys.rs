//! Keycodes to keysyms to the chrome's logical keys, and to text.
//!
//! The table is the one of `GetKeyboardMapping`, which a server with XKB fills for programs that
//! don't speak it: of two layouts the first two letters of each, and then the ones that AltGr
//! gives. Which layout it is comes with each key. A third layout is not in it. An accent waits
//! for its letter here ([`Typing`]); the Compose key does nothing yet.

use super::letters::{self, Accent};
use px_ui::input::{Key, Modifiers, Stroke};

pub const SHIFT: u16 = 0x1;
pub const LOCK: u16 = 0x2;
pub const CONTROL: u16 = 0x4;
pub const MOD1: u16 = 0x8;
pub const MOD4: u16 = 0x40;

pub fn modifiers(state: u16) -> Modifiers {
    Modifiers {
        shift: state & SHIFT != 0,
        alt: state & MOD1 != 0,
        ctrl: state & CONTROL != 0,
        meta: state & MOD4 != 0,
    }
}

/// The same for a key that is one of them: the server says what was held before it.
pub fn held_with(key: Key, state: u16, is_down: bool) -> Modifiers {
    let mut held = modifiers(state);
    match key {
        Key::Shift => held.shift = is_down,
        Key::Control => held.ctrl = is_down,
        Key::Alt => held.alt = is_down,
        Key::Meta => held.meta = is_down,
        _ => {}
    }
    held
}

/// The keys that hold others in another state, by the numbers of what they are.
const LEVEL_3: u32 = 0xfe03;
const MODE_SWITCH: u32 = 0xff7e;
const NUM_LOCK: u32 = 0xff7f;

/// The server's keycode-to-keysym table.
#[derive(Clone, Debug, Default)]
pub struct KeyMap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
    /// Which bit of the state each of those keys is.
    level_3: u16,
    mode_switch: u16,
    num_lock: u16,
}

impl KeyMap {
    pub fn new(min: u8, per: usize, syms: Vec<u32>) -> KeyMap {
        KeyMap {
            min,
            per,
            syms,
            // Where they nearly always are.
            level_3: 0x80,
            mode_switch: 0,
            num_lock: 0x10,
        }
    }

    /// With the keys that the server has for each of the eight modifiers, one after the other.
    #[must_use]
    pub fn held_by(mut self, keys: &[u8]) -> KeyMap {
        let per = keys.len() / 8;
        let of = |sym: u32| {
            let is = |k: &u8| self.at(*k, 0) == Some(sym);
            let all = keys.chunks(per.max(1)).take(8).zip(0..8u16);
            let mut all = all.filter(|(held, _)| held.iter().any(is));
            all.next().map(|(_, n)| 1 << n)
        };
        let found = (of(LEVEL_3), of(MODE_SWITCH), of(NUM_LOCK));
        self.level_3 = found.0.unwrap_or(self.level_3);
        self.mode_switch = found.1.filter(|m| *m != self.level_3).unwrap_or(0);
        self.num_lock = found.2.unwrap_or(self.num_lock);
        self
    }

    fn at(&self, keycode: u8, n: usize) -> Option<u32> {
        if n >= self.per {
            return None;
        }
        let key = usize::from(keycode.checked_sub(self.min)?);
        let at = key.checked_mul(self.per)?.checked_add(n)?;
        self.syms.get(at).copied().filter(|s| *s != 0)
    }

    /// Where the letters of the layout begin that a key is of: the first or the second.
    fn layout(&self, keycode: u8, state: u16) -> usize {
        let second = state & self.mode_switch != 0 || state >> 13 & 3 == 1;
        let has = |n| self.at(keycode, n).is_some();
        if second && (has(2) || has(3)) { 2 } else { 0 }
    }

    /// The keysym that a press gives: shift picks the second, and AltGr the two after. Caps Lock
    /// is a shift for letters, and Num Lock for the number pad.
    pub fn keysym(&self, keycode: u8, state: u16) -> Option<u32> {
        let from = self.layout(keycode, state);
        let (plain, shifted) = (self.at(keycode, from), self.at(keycode, from + 1));
        let shift = state & SHIFT != 0;
        if state & self.level_3 != 0 {
            let from = from + 4;
            // A key that has nothing there does as without.
            if let Some(third) = self.at(keycode, from) {
                let fourth = self.at(keycode, from + 1).filter(|_| shift);
                return Some(fourth.unwrap_or(third));
            }
        }
        let is_pad = shifted.is_some_and(|s| matches!(s, 0xffaa..=0xffb9));
        let lower = plain.and_then(char_of);
        let upper = shifted.and_then(char_of);
        let is_letter = lower
            .zip(upper)
            .is_some_and(|(l, u)| l != u && l.to_uppercase().eq(std::iter::once(u)));
        let locked = is_letter && state & LOCK != 0 || is_pad && state & self.num_lock != 0;
        if shift != locked {
            shifted.or(plain)
        } else {
            plain
        }
    }

    /// The letter that a key is called by, whatever is held with it. With a layout of another
    /// script it is the one of the other layout, so that Ctrl+C is where it always is.
    fn base(&self, keycode: u8, state: u16) -> Option<char> {
        let from = self.layout(keycode, state);
        let of = |n: usize| self.at(keycode, n).and_then(char_of);
        let is_latin = |c: &char| c.is_ascii();
        let here = of(from);
        here.filter(is_latin)
            .or_else(|| of(0).filter(is_latin))
            .or(here)
    }

    /// The key that was pressed or let go, for whoever asks which it is.
    pub fn key(&self, keycode: u8, state: u16) -> Option<(Key, Stroke)> {
        let sym = self.keysym(keycode, state)?;
        let types = char_of(sym).filter(|c| !c.is_control());
        let key = named(sym).or_else(|| {
            let mut c = self.base(keycode, state).or(types)?;
            // Shortcuts are where they are on an American keyboard, when no layout says where.
            if !c.is_ascii() && state & (CONTROL | MOD1 | MOD4) != 0 {
                c = american(keycode).unwrap_or(c);
            }
            Some(Key::Char(c.to_lowercase().next().unwrap_or(c)))
        })?;
        let stroke = Stroke {
            types,
            // Linux counts keys as PC keyboards do, and X11 from eight.
            place: keycode.saturating_sub(8),
            repeats: false,
        };
        Some((key, stroke))
    }
}

/// The letter that a key has on an American keyboard.
fn american(keycode: u8) -> Option<char> {
    let rows = [
        (10, "1234567890-="),
        (24, "qwertyuiop[]"),
        (38, "asdfghjkl;'`"),
        (51, "\\zxcvbnm,./"),
    ];
    let (first, row) = rows.iter().rev().find(|(first, _)| *first <= keycode)?;
    row.chars().nth(usize::from(keycode - first))
}

/// The code point a keysym stands for, if it is a character keysym.
pub fn char_of(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        0x0100_0100..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
        0xff80 => Some(' '), // KP_Space
        0xffbd => Some('='),
        0xffaa..=0xffb9 => {
            // Keypad operators and digits.
            char::from_u32(sym - 0xff80)
        }
        _ => letters::letter(sym),
    }
}

/// What was typed so far that waits for more.
#[derive(Clone, Copy, Debug, Default)]
pub struct Typing(Option<Accent>);

impl Typing {
    /// Text to insert for a press, if any: a printable character with no Control, Alt or Super
    /// held (those are shortcuts, not typing). An accent is typed with its letter.
    pub fn text_of(&mut self, sym: u32, state: u16) -> Option<String> {
        // A key that is only held with others.
        if matches!(sym, 0xffe1..=0xffee | 0xfe01..=0xfe0f | NUM_LOCK | MODE_SWITCH) {
            return None;
        }
        if state & (CONTROL | MOD1 | MOD4) != 0 {
            self.0 = None;
            return None;
        }
        let waits = self.0.take();
        if let Some(accent) = Accent::of(sym) {
            // One on another waits on as both, and where there is no such one the first is typed.
            let both = waits.and_then(|w| w.with(accent));
            self.0 = Some(both.unwrap_or(accent));
            return match (waits, both) {
                (Some(w), None) if w == accent => {
                    self.0 = None;
                    Some(w.alone.to_string())
                }
                (Some(w), None) => Some(w.alone.to_string()),
                _ => None,
            };
        }
        let c = char_of(sym).filter(|c| !c.is_control());
        let Some(accent) = waits else {
            return c.map(|c| c.to_string());
        };
        match c {
            Some(' ') => Some(accent.alone.to_string()),
            // Nothing that was typed is lost.
            Some(c) => Some(
                accent
                    .on(c)
                    .map_or_else(|| format!("{}{c}", accent.alone), |both| both.to_string()),
            ),
            None => None,
        }
    }
}

/// The key for a keysym that is no letter.
fn named(sym: u32) -> Option<Key> {
    Some(match sym {
        0xff08 => Key::Backspace,
        0xff09 | 0xfe20 | 0xff89 => Key::Tab,
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Escape,
        0xffff | 0xff9f => Key::Delete,
        0xff50 | 0xff95 => Key::Home,
        0xff51 | 0xff96 => Key::Left,
        0xff52 | 0xff97 => Key::Up,
        0xff53 | 0xff98 => Key::Right,
        0xff54 | 0xff99 => Key::Down,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        0xff57 | 0xff9c => Key::End,
        0xffe1 | 0xffe2 => Key::Shift,
        0xffe3 | 0xffe4 => Key::Control,
        0xffe9 | 0xffea => Key::Alt,
        0xffe7 | 0xffe8 | 0xffeb | 0xffec => Key::Meta,
        0xff67 => Key::Menu,
        s @ 0xffbe..=0xffc9 => Key::F((s - 0xffbe + 1) as u8),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of a German keyboard with a Russian one beside it, as a server gives them: q, 2, ü, the
    /// key that has the accents, a digit of the number pad, and the keys that hold others.
    fn map() -> KeyMap {
        let keys: [(usize, [u32; 8]); 8] = [
            (24, [0x71, 0x51, 0x6ca, 0x6ea, 0x40, 0x7d9, 0, 0]),
            (11, [0x32, 0x22, 0x32, 0x22, 0xb2, 0, 0, 0]),
            (34, [0xfc, 0xdc, 0x6c8, 0x6e8, 0xfe57, 0xfe58, 0, 0]),
            (21, [0xfe51, 0xfe50, 0, 0, 0xfe5b, 0, 0, 0]),
            (79, [0xff95, 0xffb7, 0xff95, 0xffb7, 0, 0, 0, 0]),
            (77, [NUM_LOCK, 0, 0, 0, 0, 0, 0, 0]),
            (92, [LEVEL_3, 0, 0, 0, 0, 0, 0, 0]),
            (36, [0xff0d, 0, 0xff0d, 0, 0, 0, 0, 0]),
        ];
        let mut syms = vec![0; 8 * 100];
        for (code, of) in keys {
            syms[(code - 8) * 8..(code - 7) * 8].copy_from_slice(&of);
        }
        // Two keys for each modifier: Num Lock is the fourth, and AltGr the eighth.
        let mut held = [0; 16];
        (held[8], held[15]) = (77, 92);
        KeyMap::new(8, 8, syms).held_by(&held)
    }

    const ALTGR: u16 = 0x80;
    const NUM: u16 = 0x10;
    const SECOND: u16 = 1 << 13;

    #[test]
    fn what_is_held_picks_the_letter() {
        let m = map();
        let types = |code, state| m.key(code, state).and_then(|(_, s)| s.types);
        assert_eq!(types(24, 0), Some('q'));
        assert_eq!(types(24, SHIFT), Some('Q'));
        assert_eq!(types(24, LOCK), Some('Q'));
        assert_eq!(types(24, LOCK | SHIFT), Some('q'));
        assert_eq!(types(24, ALTGR), Some('@'));
        assert_eq!(types(24, ALTGR | SHIFT), Some('Ω'));
        // Caps Lock is for letters, and not for digits.
        assert_eq!(types(11, LOCK), Some('2'));
        assert_eq!(types(34, LOCK), Some('Ü'));
        assert_eq!(types(11, ALTGR | SHIFT), Some('²'));
        assert_eq!(types(24, SECOND), Some('й'));
        assert_eq!(types(24, SECOND | SHIFT), Some('Й'));
        // One that has no second layout has the first.
        assert_eq!(m.keysym(21, SECOND), Some(0xfe51));
        assert_eq!(m.keysym(200, 0), None);
        assert_eq!(m.keysym(3, 0), None);
    }

    #[test]
    fn keys_have_a_name_and_a_place() {
        let m = map();
        let key = |code, state| m.key(code, state).map(|(k, _)| k);
        assert_eq!(key(24, SHIFT), Some(Key::Char('q')));
        assert_eq!(key(24, ALTGR), Some(Key::Char('q')));
        // Ctrl+Q is where it is with the other layout.
        assert_eq!(key(24, SECOND | CONTROL), Some(Key::Char('q')));
        // And with that one alone.
        let one = KeyMap::new(
            8,
            2,
            vec![0; 16 * 2].into_iter().chain([0x6ca, 0x6ea]).collect(),
        );
        let key_of = |state| one.key(24, state).map(|(k, _)| k);
        assert_eq!(key_of(CONTROL), Some(Key::Char('q')));
        assert_eq!(key_of(0), Some(Key::Char('й')));
        assert_eq!(key(36, 0), Some(Key::Enter));
        assert_eq!(key(79, 0), Some(Key::Home));
        assert_eq!(key(79, NUM), Some(Key::Char('7')));
        assert_eq!(key(79, NUM | SHIFT), Some(Key::Home));
        assert_eq!(key(92, 0), None);
        assert_eq!(key(21, 0), None);
        assert_eq!(m.key(24, 0).unwrap().1.place, 16);
    }

    #[test]
    fn an_accent_is_typed_with_its_letter() {
        let type_in = |all: &[u32]| {
            let mut t = Typing::default();
            let all = all.iter().filter_map(|sym| t.text_of(*sym, 0));
            all.collect::<String>()
        };
        let (acute, circumflex) = (0xfe51, 0xfe52);
        assert_eq!(type_in(&[acute, 0x65]), "é");
        assert_eq!(type_in(&[circumflex, 0x61, 0x61]), "âa");
        // Shift is held for the letter.
        assert_eq!(type_in(&[acute, 0xffe1, 0x45]), "É");
        assert_eq!(type_in(&[acute, 0x20]), "'");
        assert_eq!(type_in(&[acute, acute, 0x65]), "'e");
        assert_eq!(type_in(&[acute, 0x78]), "'x");
        // Both on one, as in Vietnamese.
        assert_eq!(type_in(&[acute, circumflex, 0x65]), "ế");
        assert_eq!(type_in(&[circumflex, acute, 0x65]), "ế");
        assert_eq!(type_in(&[acute, 0xff08, 0x65]), "e");
        assert_eq!(Typing::default().text_of(0x61, CONTROL), None);
        assert_eq!(Typing::default().text_of(0xff0d, 0), None);
        assert_eq!(char_of(0x0100_20ac), Some('\u{20ac}'));
        assert_eq!(char_of(0x20ac), Some('\u{20ac}'));
        assert_eq!(char_of(0x0100_d800), None);
        assert_eq!(char_of(0x6c1), Some('а'));
        assert_eq!(char_of(0x1b3), Some('ł'));
        assert_eq!(char_of(0x1a0), None);
    }

    #[test]
    fn modifier_bits() {
        let m = modifiers(SHIFT | CONTROL | MOD1 | MOD4);
        assert!(m.shift && m.ctrl && m.alt && m.meta);
        assert_eq!(modifiers(LOCK), Modifiers::NONE);
    }

    /// The server says what was held before the key went down or up.
    #[test]
    fn a_key_that_is_held_with_others_is_held_once_it_is_down() {
        assert_eq!(named(0xffe2), Some(Key::Shift));
        assert!(held_with(Key::Shift, 0, true).shift);
        assert!(!held_with(Key::Shift, SHIFT, false).shift);
        let both = held_with(Key::Control, SHIFT, true);
        assert!(both.shift && both.ctrl);
        assert!(held_with(Key::Char('a'), CONTROL, true).ctrl);
    }
}
