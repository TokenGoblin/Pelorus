//! `document.fonts` and `FontFace`: fonts that script brings to the page. They are put in a
//! sheet of their own, after which they are fonts of the page like those of its sheets.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::{Context, JsResult, JsValue};

use super::host::{self, FontFace, FontFaceSet, rt};
use super::sheets::{Edit, SheetOf};
use super::things::Thing;
use super::{H, Key, Page, R, boa, from_key, key};

/// A font by its description.
pub(crate) struct Face {
    family: String,
    /// What goes after `src:`.
    from: String,
    style: String,
    weight: String,
    display: String,
    range: String,
    /// What [`MORE`] names.
    more: [String; MORE.len()],
    asked: bool,
}

/// The descriptors that are handed on as they are.
const MORE: [&str; 6] = [
    "font-stretch",
    "font-feature-settings",
    "font-variation-settings",
    "ascent-override",
    "descent-override",
    "line-gap-override",
];

#[derive(Default)]
pub(crate) struct Fonts {
    /// Those of script, in the order they were put in.
    all: Vec<Key>,
    /// The sheet they are in.
    pub sheet: Option<u32>,
    /// `document.fonts.ready`, and the function that settles it while it waits.
    ready: Option<(u64, Option<u64>)>,
}

impl Fonts {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        if let Some((promise, resolve)) = self.ready {
            held(promise);
            resolve.into_iter().for_each(&mut *held);
        }
    }

    pub fn has(&self, face: Key) -> bool {
        self.all.contains(&face)
    }
}

impl Face {
    /// The rule that says what it is. Nothing in it can end the rule: a brace or a quote
    /// there is part of a string.
    fn rule(&self) -> String {
        let family = self.family.trim();
        let bare = family.trim_matches(['"', '\'']);
        let mut quoted = String::from("\"");
        for c in bare.chars() {
            if matches!(c, '"' | '\\') {
                quoted.push('\\');
            }
            quoted.push(if c == '\n' { ' ' } else { c });
        }
        quoted.push('"');
        let clean = |s: &str| s.replace(['{', '}', ';'], "");
        // An address may have a semicolon in it, as one that is data has; it is never
        // outside of the brackets.
        let more: String = MORE
            .iter()
            .zip(&self.more)
            .map(|(name, value)| format!(";{name}:{}", clean(value)))
            .collect();
        format!(
            "@font-face{{font-family:{quoted};src:{};font-style:{};font-weight:{};\
             font-display:{};unicode-range:{}{more}}}",
            self.from.replace(['{', '}'], ""),
            clean(&self.style),
            clean(&self.weight),
            clean(&self.display),
            clean(&self.range),
        )
    }
}

impl Page {
    fn face(&self, this: H<FontFace>) -> R<&Face> {
        match self.things.get(key(this)) {
            Some(Thing::Face(f)) => Ok(f),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn face_mut(&mut self, this: H<FontFace>) -> R<&mut Face> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Face(f)) => Ok(f),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn face_more(&self, this: H<FontFace>, at: usize) -> R<String> {
        Ok(self.face(this)?.more.get(at).cloned().unwrap_or_default())
    }

    fn set_face_more(&mut self, this: H<FontFace>, at: usize, value: String) -> R<()> {
        self.change_face(this, |f| {
            if let Some(m) = f.more.get_mut(at) {
                *m = value;
            }
        })
    }

    fn change_face(&mut self, this: H<FontFace>, change: impl FnOnce(&mut Face)) -> R<()> {
        change(self.face_mut(this)?);
        if self.fonts.has(key(this)) {
            self.write_faces();
        }
        Ok(())
    }

    /// Put what the fonts are now into their sheet.
    fn write_faces(&mut self) {
        let mut css = String::new();
        for at in &self.fonts.all {
            if let Some(Thing::Face(f)) = self.things.get(*at) {
                css.push_str(&f.rule());
                css.push('\n');
            }
        }
        let new = self.fonts.sheet.is_none();
        let sheet = match self.fonts.sheet {
            Some(s) => s,
            None => self.sheets.number(),
        };
        self.fonts.sheet = Some(sheet);
        let base = self.base().map(String::from).unwrap_or_default();
        let edit = Edit::Text { css, base };
        self.outside.edit_sheet(SheetOf::Made(sheet), edit);
        if new {
            self.adopt_again();
        }
        self.changed();
    }
}

/// `document.fonts.ready`: when the page is whole, and the fonts it needs with it.
pub(super) fn ready(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<JsValue> {
    let had = page.borrow().fonts.ready;
    if let Some((promise, _)) = had {
        return boa::kept_value(ctx, promise);
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let promise = JsValue::from(promise);
    let kept = boa::keep(ctx, &promise)?;
    let resolve = boa::keep(ctx, &f.resolve.into())?;
    let whole = {
        let mut p = page.borrow_mut();
        p.fonts.ready = Some((kept, Some(resolve)));
        p.ready == host::DocumentReadyState::Complete
    };
    if whole {
        are_here(ctx, page)?;
    }
    Ok(promise)
}

/// The page is whole.
pub(super) fn are_here(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let resolve = {
        let mut p = page.borrow_mut();
        p.fonts.ready.as_mut().and_then(|r| r.1.take())
    };
    let Some(resolve) = resolve else {
        return Ok(());
    };
    let set = boa::wrap::<Page, FontFaceSet>(ctx, "FontFaceSet", super::Kind::Fonts.only())?;
    if let Some(f) = boa::kept_value(ctx, resolve)?.as_object() {
        f.call(&JsValue::undefined(), &[set], ctx)?;
    }
    Ok(())
}

/// `document.fonts.load(font)`: those of script's that it names.
pub(super) fn load(ctx: &mut Context, page: &Rc<RefCell<Page>>, font: &str) -> JsResult<JsValue> {
    let named: Vec<Key> = {
        let p = page.borrow();
        let font = font.to_lowercase();
        let is = |at: &&Key| match p.things.get(**at) {
            Some(Thing::Face(f)) => {
                let name = f.family.trim_matches(['"', '\'', ' ']).to_lowercase();
                font.contains(&name)
            }
            _ => false,
        };
        p.fonts.all.iter().filter(is).copied().collect()
    };
    let list = JsArray::new(ctx)?;
    for at in named {
        let face = boa::wrap::<Page, FontFace>(ctx, "FontFace", from_key(at))?;
        list.push(face, ctx)?;
    }
    Ok(JsPromise::resolve(list, ctx)?.into())
}

/// `face.load()` and `face.loaded`. It is got when the page first has text in it, as one of
/// a sheet is.
pub(super) fn loaded(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<FontFace>,
) -> JsResult<JsValue> {
    let known = page.borrow_mut().face_mut(this).map(|f| f.asked = true);
    known.map_err(|e| boa::host_error(ctx, e))?;
    let face = boa::wrap::<Page, FontFace>(ctx, "FontFace", this)?;
    Ok(JsPromise::resolve(face, ctx)?.into())
}

/// `document.fonts.forEach`.
pub(super) fn for_each(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    f: &JsValue,
    this: &JsValue,
) -> JsResult<()> {
    let all = page.borrow().fonts.all.clone();
    let set = boa::wrap::<Page, FontFaceSet>(ctx, "FontFaceSet", super::Kind::Fonts.only())?;
    let Some(f) = f.as_callable() else {
        let e = boa_engine::JsNativeError::typ().with_message("that is no function");
        return Err(e.into());
    };
    for at in all {
        let face = boa::wrap::<Page, FontFace>(ctx, "FontFace", from_key(at))?;
        f.call(this, &[face.clone(), face, set.clone()], ctx)?;
    }
    Ok(())
}

impl host::FontFaceSetHost for Page {
    fn status(&mut self, _: H<FontFaceSet>) -> R<String> {
        let whole = self.ready == host::DocumentReadyState::Complete;
        Ok(if whole { "loaded" } else { "loading" }.to_owned())
    }

    fn size(&mut self, _: H<FontFaceSet>) -> R<u32> {
        Ok(u32::try_from(self.fonts.all.len()).unwrap_or(u32::MAX))
    }

    fn check(&mut self, _: H<FontFaceSet>, _: String, _: String) -> R<bool> {
        Ok(self.ready == host::DocumentReadyState::Complete)
    }

    fn add(&mut self, this: H<FontFaceSet>, font: H<FontFace>) -> R<H<FontFaceSet>> {
        self.face(font)?;
        if !self.fonts.has(key(font)) {
            self.fonts.all.push(key(font));
            self.write_faces();
        }
        Ok(this)
    }

    fn delete(&mut self, _: H<FontFaceSet>, font: H<FontFace>) -> R<bool> {
        let had = self.fonts.has(key(font));
        if had {
            self.fonts.all.retain(|f| *f != key(font));
            self.write_faces();
        }
        Ok(had)
    }

    fn has(&mut self, _: H<FontFaceSet>, font: H<FontFace>) -> R<bool> {
        Ok(self.fonts.has(key(font)))
    }

    fn clear(&mut self, _: H<FontFaceSet>) -> R<()> {
        if !std::mem::take(&mut self.fonts.all).is_empty() {
            self.write_faces();
        }
        Ok(())
    }
}

impl host::FontFaceHost for Page {
    fn construct(
        &mut self,
        family: String,
        source: host::DomStringOrBufferSource,
        o: host::FontFaceDescriptors,
    ) -> R<H<FontFace>> {
        let (from, asked) = match source {
            host::DomStringOrBufferSource::DomString(s) => (s, false),
            host::DomStringOrBufferSource::BufferSource(b) => {
                let coded = super::window::encode64(&b.0);
                (format!("url(\"data:font/woff2;base64,{coded}\")"), true)
            }
        };
        let face = Face {
            family,
            from,
            style: o.style,
            weight: o.weight,
            display: o.display,
            range: o.unicode_range,
            more: [
                o.stretch,
                o.feature_settings,
                o.variation_settings,
                o.ascent_override,
                o.descent_override,
                o.line_gap_override,
            ],
            asked,
        };
        Ok(from_key(self.things.add(Thing::Face(Box::new(face)))))
    }

    fn family(&mut self, this: H<FontFace>) -> R<String> {
        Ok(self.face(this)?.family.clone())
    }

    fn set_family(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.change_face(this, |f| f.family = value)
    }

    fn style(&mut self, this: H<FontFace>) -> R<String> {
        Ok(self.face(this)?.style.clone())
    }

    fn set_style(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.change_face(this, |f| f.style = value)
    }

    fn weight(&mut self, this: H<FontFace>) -> R<String> {
        Ok(self.face(this)?.weight.clone())
    }

    fn set_weight(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.change_face(this, |f| f.weight = value)
    }

    fn display(&mut self, this: H<FontFace>) -> R<String> {
        Ok(self.face(this)?.display.clone())
    }

    fn set_display(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.change_face(this, |f| f.display = value)
    }

    fn unicode_range(&mut self, this: H<FontFace>) -> R<String> {
        Ok(self.face(this)?.range.clone())
    }

    fn set_unicode_range(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.change_face(this, |f| f.range = value)
    }

    fn stretch(&mut self, this: H<FontFace>) -> R<String> {
        self.face_more(this, 0)
    }

    fn set_stretch(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.set_face_more(this, 0, value)
    }

    fn feature_settings(&mut self, this: H<FontFace>) -> R<String> {
        self.face_more(this, 1)
    }

    fn set_feature_settings(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.set_face_more(this, 1, value)
    }

    fn variation_settings(&mut self, this: H<FontFace>) -> R<String> {
        self.face_more(this, 2)
    }

    fn set_variation_settings(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.set_face_more(this, 2, value)
    }

    fn ascent_override(&mut self, this: H<FontFace>) -> R<String> {
        self.face_more(this, 3)
    }

    fn set_ascent_override(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.set_face_more(this, 3, value)
    }

    fn descent_override(&mut self, this: H<FontFace>) -> R<String> {
        self.face_more(this, 4)
    }

    fn set_descent_override(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.set_face_more(this, 4, value)
    }

    fn line_gap_override(&mut self, this: H<FontFace>) -> R<String> {
        self.face_more(this, 5)
    }

    fn set_line_gap_override(&mut self, this: H<FontFace>, value: String) -> R<()> {
        self.set_face_more(this, 5, value)
    }

    fn status(&mut self, this: H<FontFace>) -> R<String> {
        let asked = self.face(this)?.asked;
        Ok(if asked { "loaded" } else { "unloaded" }.to_owned())
    }
}
