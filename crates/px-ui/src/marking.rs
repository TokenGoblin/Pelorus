//! What a bookmark is called and which folder it is in, to be changed by the reader: a form
//! in the panel of [`crate::places`], in place of the list.

use crate::edit::{Did, TextEdit};
use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent, PlatformEffect, Preedit, PrimaryModifier};

const LABEL_H: i32 = 20;
const FIELD_H: i32 = 34;
const BUTTON_H: i32 = 32;
const CHIP_H: i32 = 26;
const GAP: i32 = 6;
/// The most rows of folders that are there.
const CHIP_ROWS: usize = 3;
/// Longest text in a field, in characters.
const MAX_CHARS: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkPart {
    Name,
    Folder,
    /// One of the folders that there are.
    Known(usize),
    Cancel,
    Save,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkLayout {
    pub name_label: Rect,
    pub name: Rect,
    pub folder_label: Rect,
    pub folder: Rect,
    /// The folders that there are, each with its number.
    pub known: Vec<(Rect, usize)>,
    pub cancel: Rect,
    pub save: Rect,
    /// Where it ends.
    pub bottom: i32,
}

/// The form for one bookmark.
#[derive(Clone, Debug)]
pub struct Marking {
    url: String,
    name: TextEdit,
    folder: TextEdit,
    /// The folders that there are, and how wide each is written.
    known: Vec<(String, i32)>,
    focus: MarkPart,
}

/// One line, without what does not show.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

impl Marking {
    /// The form, with the name ready to be typed over.
    #[must_use]
    pub fn new(url: &str, name: &str, folder: &str, known: Vec<(String, i32)>) -> Marking {
        let mut edit = TextEdit::new(&clean(name));
        edit.select_all();
        Marking {
            url: url.to_string(),
            name: edit,
            folder: TextEdit::new(&clean(folder)),
            known,
            focus: MarkPart::Name,
        }
    }

    #[must_use]
    pub fn focus(&self) -> MarkPart {
        self.focus
    }

    #[must_use]
    pub fn field(&self, part: MarkPart) -> Option<&TextEdit> {
        match part {
            MarkPart::Name => Some(&self.name),
            MarkPart::Folder => Some(&self.folder),
            _ => None,
        }
    }

    /// The field that is typed in.
    #[must_use]
    pub fn edit(&self) -> Option<&TextEdit> {
        self.field(self.focus)
    }

    fn edit_mut(&mut self) -> Option<&mut TextEdit> {
        match self.focus {
            MarkPart::Name => Some(&mut self.name),
            MarkPart::Folder => Some(&mut self.folder),
            _ => None,
        }
    }

    #[must_use]
    pub fn known(&self, i: usize) -> Option<&str> {
        self.known.get(i).map(|k| k.0.as_str())
    }

    #[must_use]
    pub fn layout(&self, x: i32, top: i32, w: i32) -> MarkLayout {
        let mut y = top;
        let mut row = |h: i32, gap: i32| {
            let r = Rect::new(x, y, w, h);
            y += h + gap;
            r
        };
        let name_label = row(LABEL_H, 2);
        let name = row(FIELD_H, 10);
        let folder_label = row(LABEL_H, 2);
        let folder = row(FIELD_H, GAP + 2);
        let mut known = Vec::new();
        let (mut at, mut rows) = (x, 0);
        for (i, (_, wide)) in self.known.iter().enumerate() {
            let wide = (wide + 20).min(w);
            if at > x && at + wide > x + w {
                (at, rows) = (x, rows + 1);
                y += CHIP_H + GAP;
            }
            if rows >= CHIP_ROWS {
                break;
            }
            known.push((Rect::new(at, y, wide, CHIP_H), i));
            at += wide + GAP;
        }
        if !known.is_empty() && rows < CHIP_ROWS {
            y += CHIP_H + GAP;
        }
        y += 8;
        let half = (w - 10) / 2;
        let cancel = Rect::new(x, y, half, BUTTON_H);
        let save = Rect::new(x + w - half, y, half, BUTTON_H);
        MarkLayout {
            name_label,
            name,
            folder_label,
            folder,
            known,
            cancel,
            save,
            bottom: y + BUTTON_H + 8,
        }
    }

    fn go_to(&mut self, part: MarkPart) {
        if self.focus != part {
            if let Some(e) = self.edit_mut() {
                e.set_preedit(None);
            }
            self.focus = part;
            if let Some(e) = self.edit_mut() {
                e.select_all();
            }
        }
    }

    /// What the reader made of it.
    #[must_use]
    pub fn request(&self) -> Effect {
        // One without a name goes by its address, which is not a name for it.
        let name = Some(self.name.text().trim()).filter(|n| *n != self.url);
        // Another way to write a folder that there is does not make another folder.
        let folder = self.folder.text().trim();
        let lower = folder.to_lowercase();
        let known = self.known.iter().find(|k| k.0.to_lowercase() == lower);
        Effect::App(AppRequest::NameBookmark {
            url: self.url.clone(),
            title: name.unwrap_or_default().to_string(),
            folder: known.map_or(folder, |k| &k.0).to_string(),
        })
    }

    /// A press on a part that does not end it. `at` is the byte of the field that the pointer
    /// is nearest to.
    pub fn press(&mut self, part: MarkPart, at: usize, extend: bool) {
        if let MarkPart::Known(i) = part {
            if let Some((name, _)) = self.known.get(i) {
                self.folder = TextEdit::new(name);
            }
            return self.go_to(MarkPart::Folder);
        }
        let had = self.focus == part;
        self.go_to(part);
        if let Some(e) = self.edit_mut().filter(|_| had) {
            e.place(at, extend);
        }
    }

    pub fn insert(&mut self, s: &str) {
        let Some(edit) = self.edit_mut() else { return };
        let goes = edit.selected_text().map_or(0, |t| t.chars().count());
        let room = (MAX_CHARS + goes).saturating_sub(edit.text().chars().count());
        let s: String = clean(s).chars().take(room).collect();
        edit.set_preedit(None);
        if !s.is_empty() {
            edit.insert(&s);
        }
    }

    pub fn set_preedit(&mut self, p: Option<Preedit>) {
        if let Some(edit) = self.edit_mut() {
            edit.set_preedit(p.map(|p| clean(&p.text)));
        }
    }

    /// A key that does not end it.
    pub fn key(&mut self, ev: KeyEvent, primary: PrimaryModifier) -> Vec<Effect> {
        let mut stops = vec![MarkPart::Name, MarkPart::Folder];
        stops.extend((0..self.known.len()).map(MarkPart::Known));
        stops.extend([MarkPart::Cancel, MarkPart::Save]);
        let now = stops.iter().position(|s| *s == self.focus).unwrap_or(0);
        let back = stops.len() - 1;
        let step = match ev.key {
            Key::Tab if ev.mods.shift => back,
            Key::Tab => 1,
            _ if self.edit().is_some() => {
                let did = self.edit_mut().map(|e| e.key(ev, primary));
                return match did {
                    Some(Did::Copy(t) | Did::Cut(t)) => {
                        vec![Effect::Platform(PlatformEffect::ClipboardWrite(t))]
                    }
                    Some(Did::Paste) => vec![Effect::Platform(PlatformEffect::ClipboardRead)],
                    _ => Vec::new(),
                };
            }
            Key::Left | Key::Up => back,
            Key::Right | Key::Down => 1,
            _ => return Vec::new(),
        };
        if let Some(next) = stops.get((now + step) % stops.len()).copied() {
            self.go_to(next);
        }
        Vec::new()
    }
}

impl MarkLayout {
    #[must_use]
    pub fn hit(&self, p: Point) -> Option<MarkPart> {
        let known = self.known.iter().map(|(r, i)| (*r, MarkPart::Known(*i)));
        [
            (self.name, MarkPart::Name),
            (self.folder, MarkPart::Folder),
            (self.cancel, MarkPart::Cancel),
            (self.save, MarkPart::Save),
        ]
        .into_iter()
        .chain(known)
        .find_map(|(r, part)| r.contains(p).then_some(part))
    }
}
