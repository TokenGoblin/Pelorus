//! `DataTransfer`, and what a page is told when the reader pastes (HTML, "The DataTransfer
//! interface"; Clipboard API and events, "The paste action").
//!
//! A page has what was pasted for as long as it is being told of it, and only when it is
//! pasted into a field of the page. What the reader copies is what the reader selected: a
//! page is not asked about that, so none can put something else in its place.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::{Context, JsResult, JsString, JsValue};

use px_dom::NodeId;
use px_dom::form::Picked;

use super::blob::Blob;
use super::host::{self, DataTransfer, DataTransferItem, DataTransferItemList, FileList, rt};
use super::things::Thing;
use super::{H, Key, Page, R, boa, from_key, key};

/// What dropping something may come to.
const EFFECTS: &[&str] = &["none", "copy", "link", "move"];
const ALLOWED: &[&str] = &[
    "none",
    "copy",
    "copyLink",
    "copyMove",
    "link",
    "linkMove",
    "move",
    "all",
    "uninitialized",
];

/// Something on its way, in each of the ways it can be said.
#[derive(Clone, Debug)]
pub(crate) struct Transfer {
    said: Vec<(String, String)>,
    /// And the files, after those.
    files: Files,
    /// Whether script made it, and may change it.
    own: bool,
    effect: &'static str,
    allowed: &'static str,
}

/// One of those, as it was when it was asked for.
#[derive(Clone, Debug)]
pub(crate) enum Carries {
    Text { kind: String, text: String },
    File(Files),
}

/// Files, each with the object of it that script has seen.
#[derive(Clone, Default)]
pub(crate) struct Files(Vec<(Blob, Option<Key>)>);

impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} files", self.0.len())
    }
}

impl Blob {
    pub(super) fn of(file: &Picked) -> Blob {
        Blob {
            bytes: Arc::clone(&file.bytes),
            kind: file.kind.clone(),
            file: Some((file.name.clone(), file.modified_ms)),
        }
    }

    fn picked(&self) -> Picked {
        let (name, modified_ms) = self.file.clone().unwrap_or_default();
        Picked {
            name,
            kind: self.kind.clone(),
            modified_ms,
            bytes: Arc::clone(&self.bytes),
        }
    }

    fn is(&self, file: &Picked) -> bool {
        let same = |f: &(String, i64)| f.0 == file.name && f.1 == file.modified_ms;
        Arc::ptr_eq(&self.bytes, &file.bytes) && self.file.as_ref().is_some_and(same)
    }
}

/// The format that a page means.
fn format_of(said: &str) -> String {
    match said.to_ascii_lowercase().as_str() {
        "text" => "text/plain".to_owned(),
        "url" => "text/uri-list".to_owned(),
        other => other.to_owned(),
    }
}

impl Page {
    fn transfer<T>(&mut self, this: H<T>) -> R<&mut Transfer> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Transfer(t)) => Ok(t),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// What is in the thing that `this` lists.
    fn listed(&mut self, this: H<DataTransferItemList>) -> R<&mut Transfer> {
        let Some(Thing::Carried(of)) = self.things.get(key(this)) else {
            return Err(rt::HostError::Stale);
        };
        let of: H<DataTransfer> = from_key(*of);
        self.transfer(of)
    }

    fn carries(&self, this: H<DataTransferItem>) -> R<&Carries> {
        match self.things.get(key(this)) {
            Some(Thing::Carries(c)) => Ok(c),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// The object of a file in a list, which is the same whenever it is asked for.
    fn file_in(&mut self, of: &mut Files, index: usize) -> Option<H<host::File>> {
        let (blob, known) = of.0.get_mut(index)?;
        if let Some(known) = known.filter(|k| self.things.get(*k).is_some()) {
            return Some(from_key(known));
        }
        let new = self.things.add(Thing::Blob(Box::new(blob.clone())));
        *known = Some(new);
        Some(from_key(new))
    }

    /// The list of the files a control holds: the same one, until they are others.
    pub(super) fn list_of_files(&mut self, of: NodeId, held: &[Picked]) -> H<FileList> {
        let known = self.file_lists.get(&of).copied();
        if let Some(known) = known
            && let Some(Thing::Files(f)) = self.things.get(known)
            && f.0.len() == held.len()
            && f.0.iter().zip(held).all(|(b, h)| b.0.is(h))
        {
            return from_key(known);
        }
        let all = held.iter().map(|f| (Blob::of(f), None)).collect();
        let new = self.things.add(Thing::Files(Files(all)));
        self.file_lists.insert(of, new);
        from_key(new)
    }

    /// What a list has, for a control to hold.
    pub(super) fn files_in(&self, list: H<FileList>) -> R<Vec<Picked>> {
        match self.things.get(key(list)) {
            Some(Thing::Files(f)) => Ok(f.0.iter().map(|f| f.0.picked()).collect()),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// What the reader pastes, for the event that tells of it.
    pub(super) fn pasted(&mut self, text: &str) -> rt::ScriptValue {
        let (i, g) = self.things.add(Thing::Transfer(Box::new(Transfer {
            said: vec![("text/plain".to_owned(), text.to_owned())],
            files: Files::default(),
            own: false,
            effect: "none",
            allowed: "uninitialized",
        })));
        rt::ScriptValue::Platform(i, g, "DataTransfer")
    }

    /// The page has been told: what was pasted is not there any more.
    pub(super) fn put_away(&mut self, event: Key) {
        let Some(Thing::Event(e)) = self.things.get(event) else {
            return;
        };
        let found = e
            .members
            .iter()
            .find(|m| matches!(m.0, "clipboardData" | "dataTransfer"));
        if let Some((_, rt::ScriptValue::Platform(i, g, _))) = found
            && let Some(Thing::Transfer(t)) = self.things.get_mut((*i, *g))
        {
            t.said.clear();
        }
    }
}

impl host::DataTransferHost for Page {
    fn construct(&mut self) -> R<H<DataTransfer>> {
        Ok(from_key(self.things.add(Thing::Transfer(Box::new(
            Transfer {
                said: Vec::new(),
                files: Files::default(),
                own: true,
                effect: "none",
                allowed: "none",
            },
        )))))
    }

    fn drop_effect(&mut self, this: H<DataTransfer>) -> R<String> {
        Ok(self.transfer(this)?.effect.to_owned())
    }

    fn set_drop_effect(&mut self, this: H<DataTransfer>, value: String) -> R<()> {
        if let Some(known) = EFFECTS.iter().find(|e| **e == value) {
            self.transfer(this)?.effect = known;
        }
        Ok(())
    }

    fn effect_allowed(&mut self, this: H<DataTransfer>) -> R<String> {
        Ok(self.transfer(this)?.allowed.to_owned())
    }

    fn set_effect_allowed(&mut self, this: H<DataTransfer>, value: String) -> R<()> {
        let t = self.transfer(this)?;
        if let Some(known) = ALLOWED.iter().find(|e| **e == value && t.own) {
            t.allowed = known;
        }
        Ok(())
    }

    fn items(&mut self, this: H<DataTransfer>) -> R<H<DataTransferItemList>> {
        self.transfer(this)?;
        Ok(from_key(self.things.add(Thing::Carried(key(this)))))
    }

    fn types(&mut self, this: H<DataTransfer>) -> R<Vec<String>> {
        let t = self.transfer(this)?;
        let files = (!t.files.0.is_empty()).then(|| "Files".to_owned());
        Ok(t.said.iter().map(|s| s.0.clone()).chain(files).collect())
    }

    fn files(&mut self, this: H<DataTransfer>) -> R<H<FileList>> {
        let files = self.transfer(this)?.files.clone();
        Ok(from_key(self.things.add(Thing::Files(files))))
    }

    // Nothing is dragged out of a page, so there is no picture of it.
    fn set_drag_image(&mut self, _: H<DataTransfer>, _: H<host::Element>, _: i32, _: i32) -> R<()> {
        Ok(())
    }

    fn get_data(&mut self, this: H<DataTransfer>, format: String) -> R<String> {
        let wanted = format_of(&format);
        let said = &self.transfer(this)?.said;
        let found = said.iter().find(|s| s.0 == wanted);
        Ok(found.map(|s| s.1.clone()).unwrap_or_default())
    }

    fn set_data(&mut self, this: H<DataTransfer>, format: String, data: String) -> R<()> {
        let (t, format) = (self.transfer(this)?, format_of(&format));
        if t.own {
            t.said.retain(|s| s.0 != format);
            t.said.push((format, data));
        }
        Ok(())
    }

    fn clear_data(&mut self, this: H<DataTransfer>, format: Option<String>) -> R<()> {
        let (t, format) = (self.transfer(this)?, format.map(|f| format_of(&f)));
        if t.own {
            t.said
                .retain(|s| format.as_ref().is_some_and(|f| s.0 != *f));
        }
        Ok(())
    }
}

impl host::DataTransferItemListHost for Page {
    fn length(&mut self, this: H<DataTransferItemList>) -> R<u32> {
        let t = self.listed(this)?;
        Ok(u32::try_from(t.said.len() + t.files.0.len()).unwrap_or(u32::MAX))
    }

    fn anonymous_getter(
        &mut self,
        this: H<DataTransferItemList>,
        index: u32,
    ) -> R<Option<H<DataTransferItem>>> {
        let (t, at) = (self.listed(this)?, index as usize);
        let one = match t.said.get(at) {
            Some((kind, text)) => Some(Carries::Text {
                kind: kind.clone(),
                text: text.clone(),
            }),
            None => {
                let file = t.files.0.get(at - t.said.len()).cloned();
                file.map(|f| Carries::File(Files(vec![f])))
            }
        };
        Ok(one.map(|c| from_key(self.things.add(Thing::Carries(c)))))
    }

    fn add(
        &mut self,
        this: H<DataTransferItemList>,
        data: String,
        kind: String,
    ) -> R<Option<H<DataTransferItem>>> {
        let (t, kind) = (self.listed(this)?, kind.to_ascii_lowercase());
        if !t.own {
            return Ok(None);
        }
        if t.said.iter().any(|s| s.0 == kind) {
            return super::dom("NotSupportedError", "there is one of that kind already");
        }
        t.said.push((kind.clone(), data.clone()));
        let one = Carries::Text { kind, text: data };
        Ok(Some(from_key(self.things.add(Thing::Carries(one)))))
    }

    fn add_1(
        &mut self,
        this: H<DataTransferItemList>,
        data: H<host::File>,
    ) -> R<Option<H<DataTransferItem>>> {
        let Some(Thing::Blob(blob)) = self.things.get(key(data)) else {
            return Err(rt::HostError::Stale);
        };
        let one = (Blob::clone(blob), Some(key(data)));
        let t = self.listed(this)?;
        if !t.own {
            return Ok(None);
        }
        t.files.0.push(one.clone());
        let one = Carries::File(Files(vec![one]));
        Ok(Some(from_key(self.things.add(Thing::Carries(one)))))
    }

    fn remove(&mut self, this: H<DataTransferItemList>, index: u32) -> R<()> {
        let (t, at) = (self.listed(this)?, index as usize);
        if !t.own {
            return Ok(());
        }
        if at < t.said.len() {
            t.said.remove(at);
        } else if at - t.said.len() < t.files.0.len() {
            t.files.0.remove(at - t.said.len());
        }
        Ok(())
    }

    fn clear(&mut self, this: H<DataTransferItemList>) -> R<()> {
        let t = self.listed(this)?;
        if t.own {
            t.said.clear();
            t.files.0.clear();
        }
        Ok(())
    }
}

impl host::DataTransferItemHost for Page {
    fn kind(&mut self, this: H<DataTransferItem>) -> R<String> {
        Ok(match self.carries(this)? {
            Carries::Text { .. } => "string".to_owned(),
            Carries::File(_) => "file".to_owned(),
        })
    }

    fn r#type(&mut self, this: H<DataTransferItem>) -> R<String> {
        Ok(match self.carries(this)? {
            Carries::Text { kind, .. } => kind.clone(),
            Carries::File(f) => f.0.first().map(|f| f.0.kind.clone()).unwrap_or_default(),
        })
    }

    fn get_as_file(&mut self, this: H<DataTransferItem>) -> R<Option<H<host::File>>> {
        let Carries::File(mut files) = self.carries(this)?.clone() else {
            return Ok(None);
        };
        let file = self.file_in(&mut files, 0);
        if let Some(Thing::Carries(c)) = self.things.get_mut(key(this)) {
            *c = Carries::File(files);
        }
        Ok(file)
    }
}

impl host::FileListHost for Page {
    fn length(&mut self, this: H<FileList>) -> R<u32> {
        match self.things.get(key(this)) {
            Some(Thing::Files(f)) => Ok(u32::try_from(f.0.len()).unwrap_or(u32::MAX)),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn item(&mut self, this: H<FileList>, index: u32) -> R<Option<H<host::File>>> {
        let Some(Thing::Files(files)) = self.things.get(key(this)) else {
            return Err(rt::HostError::Stale);
        };
        let mut files = files.clone();
        let file = self.file_in(&mut files, index as usize);
        if let Some(Thing::Files(f)) = self.things.get_mut(key(this)) {
            *f = files;
        }
        Ok(file)
    }
}

/// `item.getAsString`.
pub(super) fn tell(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DataTransferItem>,
    then: Option<rt::Callback<host::FunctionStringCallback>>,
) -> JsResult<()> {
    let text = page.borrow().carries(this).map(|c| match c {
        Carries::Text { text, .. } => Some(text.clone()),
        Carries::File(_) => None,
    });
    let Some(text) = text.map_err(|e| boa::host_error(ctx, e))? else {
        return Ok(());
    };
    if let Some(then) = then
        && let Some(then) = boa::kept_value(ctx, then.id)?.as_object()
    {
        let text = JsValue::from(JsString::from(text.as_str()));
        crate::runtime::tell_later(page, then, vec![text]);
    }
    Ok(())
}
