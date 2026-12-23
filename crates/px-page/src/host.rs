//! The pages of one process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use px_ipc::page::{FromPage, Home, News, Opening, PageId, Pages, ToPage};
use px_ui::input::PrimaryModifier;

use crate::view::View;

/// The window said something that makes no sense, so there is no telling what it thinks
/// is here. The process ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

/// Takes what the window says and answers it. See the crate documentation.
#[derive(Default)]
pub struct Host {
    primary: Option<PrimaryModifier>,
    pages: BTreeMap<PageId, View>,
}

impl Host {
    /// Do what the window says. What there is to answer goes to `out`.
    ///
    /// # Errors
    ///
    /// When it is out of order. A page that has been closed, or never was, is not: the
    /// two sides pass each other.
    pub fn take(&mut self, message: ToPage, out: &mut Vec<FromPage>) -> Result<(), Broken> {
        if let ToPage::Begin { command, .. } = message {
            let primary = if command {
                PrimaryModifier::Meta
            } else {
                PrimaryModifier::Ctrl
            };
            return match self.primary.replace(primary) {
                None => Ok(()),
                Some(_) => Err(Broken),
            };
        }
        let primary = self.primary.ok_or(Broken)?;
        let mut on = |page: PageId, f: &mut dyn FnMut(&mut View)| {
            if let Some(v) = self.pages.get_mut(&page) {
                f(v);
            }
        };
        match message {
            // For whoever reads the fonts.
            ToPage::Begin { .. } | ToPage::Face(_) | ToPage::FaceBytes { .. } => {
                return Err(Broken);
            }
            ToPage::Open { page, opening } => {
                let view = View::new(page, opening, primary);
                if self.pages.insert(page, view).is_some() {
                    return Err(Broken);
                }
            }
            ToPage::Body { page, bytes, last } => {
                on(page, &mut |v| v.body(bytes.as_slice(), last));
            }
            ToPage::Part {
                page,
                need,
                bytes,
                last,
            } => on(page, &mut |v| v.part(need, bytes.as_slice(), last)),
            ToPage::Missing { page, need } => on(page, &mut |v| v.missing(need)),
            ToPage::Stop { page } => on(page, &mut View::stop),
            ToPage::Show { page, look } => on(page, &mut |v| v.show(look)),
            ToPage::Place {
                page,
                scrolled,
                fragment,
            } => on(page, &mut |v| {
                let fragment = fragment.as_ref().map(|f| f.as_str().to_string());
                v.place(scrolled.clone(), fragment);
            }),
            ToPage::Input { page, input } => on(page, &mut |v| v.input(input.clone())),
            ToPage::Find { page, what } => {
                on(page, &mut |v| v.find(what.as_str().to_string()));
            }
            ToPage::FindStep { page, back } => on(page, &mut |v| v.find_step(back)),
            ToPage::FindEnd { page, select } => on(page, &mut |v| v.find_end(select)),
            ToPage::Close { page } => {
                self.pages.remove(&page);
            }
            ToPage::Tick(n) => {
                self.settle(out);
                out.push(FromPage::Tock(n));
            }
        }
        Ok(())
    }

    /// When something is to be done without the window saying anything.
    #[must_use]
    pub fn wakes(&self) -> Option<Duration> {
        self.pages.values().filter_map(View::wakes).min()
    }

    /// Do what the time has come for.
    pub fn on_time(&mut self, out: &mut Vec<FromPage>) {
        for v in self.pages.values_mut() {
            v.on_time();
        }
        self.settle(out);
    }

    fn settle(&mut self, out: &mut Vec<FromPage>) {
        for v in self.pages.values_mut() {
            v.settle(out);
        }
    }
}

/// Pages in the window's own process, for tests of the window: the same messages, and no
/// process, sandbox or waiting. The browser never uses it. Clones are the same pages, so
/// that a test can look at what it gave away.
#[derive(Clone, Default)]
pub struct Local(Rc<RefCell<Inner>>);

#[derive(Default)]
struct Inner {
    host: Host,
    out: Vec<FromPage>,
}

impl Local {
    /// Look at a page.
    ///
    /// # Panics
    ///
    /// When there is none of this number.
    pub fn look<R>(&self, page: PageId, f: impl FnOnce(&View) -> R) -> R {
        let inner = self.0.borrow();
        let view = inner.host.pages.get(&page);
        assert!(view.is_some(), "there is no page {page:?}");
        #[allow(clippy::unwrap_used)]
        f(view.unwrap())
    }

    /// How many there are.
    #[must_use]
    pub fn count(&self) -> usize {
        self.0.borrow().host.pages.len()
    }

    fn say(&self, message: ToPage) {
        let Inner { host, out } = &mut *self.0.borrow_mut();
        host.primary.get_or_insert(PrimaryModifier::Ctrl);
        let done = host.take(message, out);
        assert_eq!(done, Ok(()), "the window spoke out of order");
    }
}

impl Pages for Local {
    fn open(&mut self, page: PageId, _: &Home, opening: Opening) {
        self.say(ToPage::Open { page, opening });
    }

    fn tell(&mut self, message: ToPage) {
        self.say(message);
    }

    fn flush(&mut self) {
        self.say(ToPage::Tick(0));
    }

    fn news(&mut self) -> Vec<News> {
        let Inner { host, out } = &mut *self.0.borrow_mut();
        if host.wakes() == Some(Duration::ZERO) {
            host.on_time(out);
        }
        let said = out.drain(..);
        said.filter(|m| m.page().is_some())
            .map(News::Said)
            .collect()
    }

    fn is_settled(&self, _: PageId) -> bool {
        self.0.borrow().out.is_empty()
    }

    fn wait(&mut self, _: Duration) {}
}
