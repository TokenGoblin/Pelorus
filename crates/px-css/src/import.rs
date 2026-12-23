//! `@import` (CSS Cascade 5 section 2).
//!
//! Stylo parses the rule and asks its embedder for the sheet. Nothing is fetched
//! here: [`import_urls`] says what a sheet imports, so the host can fetch it first,
//! and the engine then takes the text from the lookup the host passes in. A sheet
//! the host does not have is a failed load: the rule stays and does nothing.
//!
//! A sheet may import itself, directly or through others, and one that imports two
//! that each import two more doubles at every step. A sheet already being imported
//! is refused, and so is everything past [`MAX_DEPTH`] and [`MAX_IMPORTS`].

use std::cell::{Cell, RefCell};

use style::context::QuirksMode;
use style::media_queries::MediaList;
use style::servo_arc::Arc;
use style::shared_lock::{Locked, SharedRwLock};
use style::stylesheets::import_rule::{ImportLayer, ImportSheet, ImportSupportsCondition};
use style::stylesheets::{
    AllowImportRules, ImportRule, Origin, Stylesheet, StylesheetLoader, UrlExtraData,
};
use style::values::{CssUrl, SourceLocation};

/// How deep imports may nest.
pub const MAX_DEPTH: usize = 8;
/// How many imports one top-level sheet may make, all levels together.
pub const MAX_IMPORTS: usize = 64;

/// Where the text of an imported sheet comes from: its absolute URL in, its CSS out.
pub type Lookup<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// The base URL of a sheet, or `about:invalid` for one that does not parse: the
/// sheet still cascades, and only its relative references go nowhere, which is what
/// a 404 on them would do.
fn base_of(url: &str) -> UrlExtraData {
    let base = url::Url::parse(url)
        .unwrap_or_else(|_| url::Url::parse("about:invalid").expect("a valid literal"));
    UrlExtraData(Arc::new(base))
}

struct Loader<'a> {
    lookup: &'a Lookup<'a>,
    origin: Origin,
    /// The sheets being parsed, outermost first.
    open: RefCell<Vec<String>>,
    left: Cell<usize>,
    /// A sheet to give the next request in place of a lookup: how [`parse`] puts a
    /// `media` attribute on one.
    own: Cell<Option<(&'a str, &'a str)>>,
}

impl Loader<'_> {
    fn parse(
        &self,
        css: &str,
        url: &str,
        media: Arc<Locked<MediaList>>,
        lock: &SharedRwLock,
    ) -> Stylesheet {
        self.open.borrow_mut().push(url.to_string());
        let sheet = Stylesheet::from_str(
            &crate::lacking::readable(css),
            base_of(url),
            self.origin,
            media,
            lock.clone(),
            Some(self),
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        );
        self.open.borrow_mut().pop();
        sheet
    }

    /// The text of the sheet at `url`, if it may be imported here.
    fn text(&self, url: &str) -> Option<String> {
        let refused = {
            let open = self.open.borrow();
            open.len() > MAX_DEPTH || open.iter().any(|u| u == url)
        };
        if refused {
            return None;
        }
        self.left.set(self.left.get().checked_sub(1)?);
        (self.lookup)(url)
    }
}

impl StylesheetLoader for Loader<'_> {
    fn request_stylesheet(
        &self,
        url: CssUrl,
        source_location: SourceLocation,
        lock: &SharedRwLock,
        media: Arc<Locked<MediaList>>,
        supports: Option<ImportSupportsCondition>,
        layer: ImportLayer,
    ) -> Arc<Locked<ImportRule>> {
        let sheet = if let Some((css, base)) = self.own.take() {
            Some(self.parse(css, base, media, lock))
        } else if supports.as_ref().is_some_and(|s| !s.enabled) {
            None
        } else {
            url.url().and_then(|u| {
                let u = u.as_str().split('#').next().unwrap_or("");
                self.text(u).map(|css| self.parse(&css, u, media, lock))
            })
        };
        Arc::new(lock.wrap(ImportRule {
            url,
            stylesheet:
                sheet.map_or_else(ImportSheet::new_refused, |s| ImportSheet::new(Arc::new(s))),
            supports,
            layer,
            source_location,
        }))
    }
}

/// Parse one top-level sheet and everything it imports.
///
/// `media` is the owner element's `media` attribute, empty for none. It is a media
/// query list, the same grammar as the end of an `@import`, so the sheet is parsed
/// as the target of one.
pub(crate) fn parse(
    css: &str,
    url: &str,
    media: &str,
    origin: Origin,
    lock: &SharedRwLock,
    lookup: &Lookup<'_>,
) -> Stylesheet {
    let loader = Loader {
        lookup,
        origin,
        open: RefCell::new(Vec::new()),
        left: Cell::new(MAX_IMPORTS),
        own: Cell::new(None),
    };
    let all = Arc::new(lock.wrap(MediaList::empty()));
    let media = media.trim();
    if media.is_empty() {
        return loader.parse(css, url, all, lock);
    }
    // Text that could end the prelude early is not a media query list, and
    // neither is what `@import` allows before one.
    let head = media.to_ascii_lowercase();
    let list = if media.contains(['{', '}', ';'])
        || head.starts_with("layer")
        || head.starts_with("supports")
    {
        "not all"
    } else {
        media
    };
    loader.own.set(Some((css, url)));
    loader.parse(
        &format!("@import url(\"about:sheet\") {list};"),
        "about:owner",
        all,
        lock,
    )
}

/// The absolute URLs a sheet imports itself, in order, without duplicates. An
/// import whose `supports()` is false is not listed; one whose media query does not
/// match is, because the window can change until it does.
#[must_use]
pub fn import_urls(css: &str, url: &str) -> Vec<String> {
    // `supports()` has to answer as it will when the sheet is used.
    crate::engine::enable_the_css_this_engine_claims_to_support();
    let found = RefCell::new(Vec::new());
    let note = |u: &str| {
        let mut found = found.borrow_mut();
        if !found.iter().any(|f| f == u) {
            found.push(u.to_string());
        }
        None
    };
    let _ = parse(css, url, "", Origin::Author, &SharedRwLock::new(), &note);
    found.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_says_what_it_imports() {
        let css = "@charset 'utf-8'; @import 'a.css'; @import url(sub/b.css) screen; \
                   @import '../c.css' layer(x) supports(color: red); \
                   @import 'no.css' supports(colour: red); @import 'a.css' print; \
                   p { color: red } @import 'late.css';";
        assert_eq!(
            import_urls(css, "https://a.test/s/main.css"),
            [
                "https://a.test/s/a.css",
                "https://a.test/s/sub/b.css",
                "https://a.test/c.css"
            ]
        );
    }

    #[test]
    fn a_sheet_that_imports_itself_and_one_that_doubles_both_end() {
        let asked = Cell::new(0usize);
        let me = |_: &str| {
            asked.set(asked.get() + 1);
            Some("@import 'me.css'; @import 'me.css';".to_string())
        };
        let lock = SharedRwLock::new();
        let run = |lookup: &Lookup<'_>| {
            asked.set(0);
            let url = "https://a.test/me.css";
            let _ = parse("@import 'me.css';", url, "", Origin::Author, &lock, lookup);
            asked.get()
        };
        assert_eq!(run(&me), 0, "already open");
        // A new name every time, so only the caps stop it.
        let fresh = |_: &str| {
            let n = asked.get() + 1;
            asked.set(n);
            Some(format!("@import '{n}a.css'; @import '{n}b.css';"))
        };
        assert_eq!(run(&fresh), 0, "me.css imports only itself");
        asked.set(0);
        let top = "@import 'x.css'; @import 'y.css';";
        let _ = parse(
            top,
            "https://a.test/top.css",
            "",
            Origin::Author,
            &lock,
            &fresh,
        );
        assert_eq!(asked.get(), MAX_IMPORTS);
    }
}
