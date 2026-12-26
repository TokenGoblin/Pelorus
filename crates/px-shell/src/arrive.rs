//! A page as it reaches the window: what it is, its bytes, and who answers for what it
//! needs.
//!
//! The window never reads the bytes. They go to the process that holds the page
//! (`px_ipc::page`), which asks for the rest; [`beside`] answers for a page that is a
//! file, and [`crate::web`] for one from the web.

use std::path::{Component, Path};
use std::sync::Arc;

use px_ipc::page::{Base, Home, Need, Opening, PageId, Shown, TitleText, UrlText, Work};
use px_net::browse::{
    MAX_FONT_BYTES, MAX_IMAGE_BYTES, MAX_SCRIPT_BYTES, MAX_STYLESHEET_BYTES, Source,
};
use px_net::doors::Asks;
use px_ui::text::sanitize;

/// The beginning of a page.
#[derive(Clone, Debug)]
pub struct Arrived {
    pub opening: Opening,
    pub body: Vec<u8>,
    /// That is only the beginning of it ([`crate::loads::Step::Body`]).
    pub more: bool,
    /// Which process it goes to, but for the tab.
    pub site: String,
    /// It is one of ours, saying why there is no other.
    pub failed: bool,
    /// For a web page: the URL after redirects, which becomes the tab's address.
    pub final_url: Option<String>,
    /// What comes after its `#`, where that is not what was asked for.
    pub fragment: Option<String>,
    /// For a web page: what its links and forms go out with.
    pub from: Option<Arc<Source>>,
    /// Its site asked for it not to be kept.
    pub no_store: bool,
    /// It is the answer to the form that was sent, so asking for it again is sending the
    /// form again.
    pub posted: bool,
    /// Its server asks who the reader is.
    pub asks: Option<Asks>,
    /// It is written in the page around it (`srcdoc`), so it has no address.
    pub written: bool,
    /// It is the empty page that this one has made for a window that it opened.
    pub near: Option<Near>,
}

/// Who has made a page that comes: by which number, and of which tab its process is.
#[derive(Clone, Copy, Debug)]
pub struct Near {
    pub by: PageId,
    pub number: u32,
    pub group: u64,
}

impl Arrived {
    fn new(site: String, base: Base, body: Vec<u8>) -> Arrived {
        Arrived {
            opening: Opening {
                shown: Shown::Page,
                content_type: None,
                base,
                name: TitleText::truncated(String::new()),
                scripts_of: None,
                within: None,
                opened: None,
                leads_on: None,
            },
            body,
            more: false,
            site,
            failed: false,
            final_url: None,
            fragment: None,
            from: None,
            no_store: false,
            posted: false,
            asks: None,
            written: false,
            near: None,
        }
    }

    /// A page of ours, with nothing around it.
    #[must_use]
    pub fn own(source: &str) -> Arrived {
        Arrived::new(String::new(), Base::None, source.as_bytes().to_vec())
    }

    /// As [`Arrived::own`], in place of the page that was asked for.
    #[must_use]
    pub fn failed(source: &str) -> Arrived {
        Arrived {
            failed: true,
            ..Arrived::own(source)
        }
    }

    /// A file of this computer. Each has a process of its own: one page has no business
    /// with another only because both are here.
    #[must_use]
    pub fn file(path: &Path, body: Vec<u8>) -> Arrived {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let path = path.to_string_lossy().into_owned();
        let site = format!("file:{path}");
        let base = UrlText::new(path).map_or(Base::None, Base::File);
        Arrived::new(site, base, body)
    }

    /// What the web answered with, which is not empty.
    #[must_use]
    pub fn web(doc: px_net::browse::Document, shown: Shown, name: &str) -> Arrived {
        let base = UrlText::new(doc.url.clone()).map_or(Base::None, Base::Web);
        Arrived {
            opening: Opening {
                shown,
                content_type: doc
                    .content_type
                    .and_then(|t| px_ipc::page::ShortText::new(t).ok()),
                base,
                name: TitleText::truncated(sanitize(name)),
                scripts_of: origin_of(&doc.source),
                within: None,
                opened: None,
                leads_on: doc
                    .leads_on
                    .and_then(|t| px_ipc::page::ShortText::new(t).ok()),
            },
            final_url: Some(doc.url.clone()),
            fragment: doc.fragment,
            from: Some(doc.source),
            no_store: doc.no_store,
            posted: doc.posted,
            asks: doc.asks,
            ..Arrived::new(site_of(&doc.url), Base::None, doc.body)
        }
    }

    /// A page that is written in a frame of another one, whose references are relative to
    /// `base`, or to what the source says.
    #[must_use]
    pub fn written(source: Arc<Source>, base: Option<String>, text: &str) -> Arrived {
        let url = base.unwrap_or_else(|| source.url().to_owned());
        let base = UrlText::new(url).map_or(Base::None, Base::Web);
        let mut page = Arrived::new("written".to_owned(), base, text.as_bytes().to_vec());
        page.opening.scripts_of = origin_of(&source);
        Arrived {
            from: Some(source),
            written: true,
            ..page
        }
    }

    /// The worker of a page, which is `source`. It has a process of its own.
    #[must_use]
    pub fn work(source: Arc<Source>, work: &Work) -> Arrived {
        let text = work.text.as_ref().map(|t| t.as_str());
        let url = Some(work.url.as_str().to_owned());
        let mut page = Arrived::written(source, url, text.unwrap_or_default());
        page.opening.shown = Shown::Work {
            module: work.module,
            here: text.is_some(),
        };
        Arrived {
            site: "work".to_owned(),
            ..page
        }
    }

    /// The process it goes to, opened in the tab `group`.
    #[must_use]
    pub fn home(&self, group: u64) -> Home {
        Home {
            group,
            site: self.site.clone(),
        }
    }
}

fn origin_of(source: &Source) -> Option<UrlText> {
    UrlText::new(source.origin()?).ok()
}

/// What pages share a process: those of one origin. (ADR 045 keys processes by the
/// top-level site and the origin; a page that is not in a frame has one for both.)
fn site_of(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    format!("{scheme}://{}", rest.get(..end).unwrap_or(""))
}

/// What the page that is the file `page` may have of the files next to it: those at or
/// below its directory, and nothing with another name for them. The page's process asks
/// by path, and may ask for any.
#[must_use]
pub fn beside(page: &Path, need: &Need) -> Option<Vec<u8>> {
    let (path, most) = match need {
        Need::Sheet(p, _) => (p, MAX_STYLESHEET_BYTES),
        Need::Picture(p, _) => (p, MAX_IMAGE_BYTES),
        Need::Font(p) => (p, MAX_FONT_BYTES),
        Need::Script { url, .. } => (url, MAX_SCRIPT_BYTES),
        // A file has no policy to ask.
        _ => return None,
    };
    let path = Path::new(path.as_str());
    let dir = std::path::absolute(page).ok()?.parent()?.to_path_buf();
    let plain = |c: Component<'_>| !matches!(c, Component::ParentDir | Component::CurDir);
    if !path.is_absolute() || !path.components().all(plain) || !path.starts_with(&dir) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > most as u64 {
        return None;
    }
    std::fs::read(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_shares_a_process_with_its_own_origin() {
        let site = |u| site_of(u);
        assert_eq!(site("https://a.example/x?y#z"), "https://a.example");
        assert_eq!(site("https://a.example"), "https://a.example");
        assert_ne!(site("http://a.example/"), site("https://a.example/"));
        assert_ne!(site("https://a.example:8/"), site("https://a.example/"));
        assert_ne!(site("https://b.a.example/"), site("https://a.example/"));
    }

    #[test]
    fn a_file_has_only_what_is_beside_it() {
        let dir = std::env::temp_dir().join(format!("px-beside-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("site/deep")).unwrap();
        for f in ["secret.css", "site/a.css", "site/deep/b.css"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        let page = dir.join("site/p.html");
        let ask = |p: std::path::PathBuf| {
            let p = p.to_string_lossy().into_owned();
            beside(&page, &Need::Sheet(UrlText::new(p).unwrap(), None))
        };
        assert!(ask(dir.join("site/a.css")).is_some());
        assert!(ask(dir.join("site/deep/b.css")).is_some());
        assert_eq!(ask(dir.join("secret.css")), None);
        assert_eq!(ask(dir.join("site/../secret.css")), None);
        assert_eq!(ask(dir.join("site/deep")), None);
        assert_eq!(ask("a.css".into()), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
