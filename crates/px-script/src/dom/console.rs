//! `console` (<https://console.spec.whatwg.org/>). There is nowhere to read it in the
//! window yet: the last of it is kept for tests and for whoever looks into a page.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::JsValue;

use super::{Page, host};

type R<T> = host::rt::HostResult<T>;

/// Lines that are kept, and characters of each.
const LINES: usize = 100;
const LENGTH: usize = 500;

/// Write values down without running anything of the page's.
pub(super) fn say(page: &Rc<RefCell<Page>>, how: &str, data: &[JsValue]) {
    let mut line = format!("{how}:");
    for v in data {
        line.push(' ');
        match v.as_string() {
            Some(s) => line.extend(s.to_std_string_lossy().chars().take(LENGTH)),
            None if v.is_object() => line.push_str(&what(v)),
            None => line.push_str(&v.display().to_string()),
        }
        if line.len() > LENGTH {
            break;
        }
    }
    let line = line.chars().take(LENGTH).collect();
    if let Ok(mut page) = page.try_borrow_mut() {
        if page.said.len() >= LINES {
            page.said.pop_front();
        }
        page.said.push_back(line);
    }
}

/// An error as it says itself, and of anything else only that it is an object.
fn what(v: &JsValue) -> String {
    match v.as_object() {
        Some(o) if o.is::<boa_engine::builtins::error::Error>() => v.display().to_string(),
        Some(o) if o.is_array() => "[…]".to_owned(),
        Some(o) if o.is_callable() => "function".to_owned(),
        _ => "{…}".to_owned(),
    }
}

impl host::ConsoleHost for Page {
    fn clear(&mut self) -> R<()> {
        self.said.clear();
        Ok(())
    }

    fn table(&mut self, _: Option<host::rt::ScriptValue>, _: Option<Vec<String>>) -> R<()> {
        Ok(())
    }

    fn dir(
        &mut self,
        _: Option<host::rt::ScriptValue>,
        _: Option<Option<host::rt::ObjectHandle>>,
    ) -> R<()> {
        Ok(())
    }

    fn count(&mut self, _: String) -> R<()> {
        Ok(())
    }

    fn count_reset(&mut self, _: String) -> R<()> {
        Ok(())
    }

    fn group_end(&mut self) -> R<()> {
        Ok(())
    }

    fn time(&mut self, _: String) -> R<()> {
        Ok(())
    }

    fn time_log(&mut self, _: String, _: Vec<host::rt::ScriptValue>) -> R<()> {
        Ok(())
    }

    fn time_end(&mut self, _: String) -> R<()> {
        Ok(())
    }
}
