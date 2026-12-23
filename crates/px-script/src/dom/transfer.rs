//! `DataTransfer`, and what a page is told when the reader pastes (HTML, "The DataTransfer
//! interface"; Clipboard API and events, "The paste action").
//!
//! A page has what was pasted for as long as it is being told of it, and only when it is
//! pasted into a field of the page. What the reader copies is what the reader selected: a
//! page is not asked about that, so none can put something else in its place.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult, JsString, JsValue};

use super::host::{self, DataTransfer, DataTransferItem, DataTransferItemList, FileList, rt};
use super::things::Thing;
use super::{H, Key, Kind, Page, R, boa, from_key, key};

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
    /// Whether script made it, and may change it.
    own: bool,
    effect: &'static str,
    allowed: &'static str,
}

/// One of those, as it was when it was asked for.
#[derive(Clone, Debug)]
pub(crate) struct Carries {
    kind: String,
    text: String,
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

    /// What the reader pastes, for the event that tells of it.
    pub(super) fn pasted(&mut self, text: &str) -> rt::ScriptValue {
        let (i, g) = self.things.add(Thing::Transfer(Box::new(Transfer {
            said: vec![("text/plain".to_owned(), text.to_owned())],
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
        let found = e.members.iter().find(|m| m.0 == "clipboardData");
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
        let said = &self.transfer(this)?.said;
        Ok(said.iter().map(|s| s.0.clone()).collect())
    }

    fn files(&mut self, _: H<DataTransfer>) -> R<H<FileList>> {
        Ok(Kind::NoFiles.only())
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
        Ok(u32::try_from(self.listed(this)?.said.len()).unwrap_or(u32::MAX))
    }

    fn anonymous_getter(
        &mut self,
        this: H<DataTransferItemList>,
        index: u32,
    ) -> R<Option<H<DataTransferItem>>> {
        let said = self.listed(this)?.said.get(index as usize).cloned();
        Ok(said
            .map(|(kind, text)| from_key(self.things.add(Thing::Carries(Carries { kind, text })))))
    }

    fn remove(&mut self, this: H<DataTransferItemList>, index: u32) -> R<()> {
        let t = self.listed(this)?;
        if t.own && (index as usize) < t.said.len() {
            t.said.remove(index as usize);
        }
        Ok(())
    }

    fn clear(&mut self, this: H<DataTransferItemList>) -> R<()> {
        let t = self.listed(this)?;
        if t.own {
            t.said.clear();
        }
        Ok(())
    }
}

impl host::DataTransferItemHost for Page {
    fn kind(&mut self, _: H<DataTransferItem>) -> R<String> {
        Ok("string".to_owned())
    }

    fn r#type(&mut self, this: H<DataTransferItem>) -> R<String> {
        Ok(self.carries(this)?.kind.clone())
    }

    fn get_as_file(&mut self, _: H<DataTransferItem>) -> R<Option<H<host::File>>> {
        Ok(None)
    }
}

impl host::FileListHost for Page {
    fn length(&mut self, _: H<FileList>) -> R<u32> {
        Ok(0)
    }

    fn item(&mut self, _: H<FileList>, _: u32) -> R<Option<H<host::File>>> {
        Ok(None)
    }
}

/// `item.getAsString`.
pub(super) fn tell(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DataTransferItem>,
    then: Option<rt::Callback<host::FunctionStringCallback>>,
) -> JsResult<()> {
    let text = page.borrow().carries(this).map(|c| c.text.clone());
    let text = text.map_err(|e| boa::host_error(ctx, e))?;
    if let Some(then) = then
        && let Some(then) = boa::kept_value(ctx, then.id)?.as_object()
    {
        let text = JsValue::from(JsString::from(text.as_str()));
        crate::runtime::tell_later(page, then, vec![text]);
    }
    Ok(())
}
