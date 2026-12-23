//! A page on its way in: from its bytes to a source with everything around it.
//!
//! Nothing here reads a file or a socket. What the page needs is asked for ([`Need`])
//! and arrives when it arrives; what it already carries in itself (an inline style, a
//! `data:` picture) is asked *about*, when it came from the web, because the site's own
//! policy may refuse it. In order:
//!
//! 1. its `<base>` and its inline styles are asked about;
//! 2. its stylesheets, then what they import, and so on down, a level at a time;
//! 3. now it can be read ([`Load::is_ready`]); its pictures and fonts are asked for;
//! 4. when those are here, or refused, or too late, it is whole ([`Load::is_whole`]).
//!
//! Whatever does not come is simply not there: a page shows without it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_css::font_face::{FontDisplay, FontFaceDecl, FontSource};
use px_css::import::import_urls;
use px_ipc::page::{Base, FromPage, LongText, Need, NeedId, Opening, PageId, Shown, UrlText};
use px_layout::fontset::build_page_fonts;
use px_websec::data_url::{decode, is_data_url};

use crate::decode::decode_html;
use crate::images;
use crate::page::{Resources, font_plan, image_plan, inline_sheet, plan};

/// The longest stylesheet.
pub const MAX_SHEET_BYTES: usize = 2 << 20;
/// The longest picture, as it is sent.
pub const MAX_PICTURE_BYTES: usize = 8 << 20;
/// The longest font file.
pub const MAX_FONT_BYTES: usize = 8 << 20;
/// The longest page.
pub const MAX_PAGE_BYTES: usize = 64 << 20;
/// The most stylesheets of one page, imported ones included.
pub const MAX_SHEETS: usize = 32;

/// How long a page waits for its fonts: what CSS Fonts 4 gives a font to block text.
/// The page is laid out once with those that are here by then, and nothing is swapped in
/// later.
pub const FONT_BUDGET: Duration = Duration::from_secs(3);
/// How long a `font-display: optional` font may take.
pub const OPTIONAL_BUDGET: Duration = Duration::from_millis(100);

/// Something that was asked for.
enum What {
    Base,
    Style(String),
    /// Whether these, which are `data:` stylesheets, may be used.
    InlineSheets(Vec<String>),
    InlinePictures(Vec<String>),
    InlineFonts,
    Sheet(String),
    Picture(String),
    Font(String),
}

impl What {
    fn limit(&self) -> usize {
        match self {
            What::Base => px_ipc::page::MAX_URL_BYTES,
            What::Style(_)
            | What::InlineSheets(_)
            | What::InlinePictures(_)
            | What::InlineFonts => 0,
            What::Sheet(_) => MAX_SHEET_BYTES,
            What::Picture(_) => MAX_PICTURE_BYTES,
            What::Font(_) => MAX_FONT_BYTES,
        }
    }
}

struct Waiting {
    what: What,
    body: Vec<u8>,
    since: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Its bytes are arriving.
    Body,
    /// What it is relative to and may use is being asked.
    Rules,
    Sheets,
    /// It can be read; pictures and fonts are on their way.
    Rest,
    Whole,
}

/// See the module documentation.
pub struct Load {
    page: PageId,
    shown: Shown,
    content_type: Option<String>,
    name: String,
    /// It has a policy that is asked about what it carries in itself.
    policy: bool,
    body: Vec<u8>,
    stage: Stage,
    next: u32,
    waiting: BTreeMap<NeedId, Waiting>,
    links: Vec<String>,
    styles: Vec<String>,
    /// Stylesheets of the next level.
    below: Vec<String>,
    asked: HashSet<String>,
    decls: Vec<FontFaceDecl>,
    fonts: HashMap<String, Option<Vec<u8>>>,
    /// Whether `data:` fonts may be used, once that is known.
    inline_fonts: Option<bool>,
    fonts_since: Option<Instant>,
    pixels: usize,
    pub title: String,
    pub source: String,
    pub res: Resources,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A page that says why there is none.
pub(crate) fn cannot(why: &str) -> String {
    format!(
        "<!doctype html><title>{0}</title><body style=\"padding: 32px 40px\"><p>{0}</p>",
        escape(why)
    )
}

impl Load {
    #[must_use]
    pub fn new(page: PageId, opening: Opening) -> Load {
        let mut res = Resources::default();
        let mut policy = false;
        match opening.base {
            Base::None => {}
            Base::Web(url) => {
                policy = true;
                res.base = Some(url.into_string());
            }
            Base::File(path) => res.file = Some(path.into_string().into()),
        }
        Load {
            page,
            shown: opening.shown,
            content_type: opening.content_type.map(|t| t.into_string()),
            name: opening.name.into_string(),
            policy,
            body: Vec::new(),
            stage: Stage::Body,
            next: 0,
            waiting: BTreeMap::new(),
            links: Vec::new(),
            styles: Vec::new(),
            below: Vec::new(),
            asked: HashSet::new(),
            decls: Vec::new(),
            fonts: HashMap::new(),
            inline_fonts: (!policy).then_some(true),
            fonts_since: None,
            pixels: 0,
            title: String::new(),
            source: String::new(),
            res,
        }
    }

    /// It can be read.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        matches!(self.stage, Stage::Rest | Stage::Whole)
    }

    /// Nothing more of it will come.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.stage == Stage::Whole
    }

    /// When to look at the clock again ([`Load::late`]).
    #[must_use]
    pub fn wakes(&self) -> Option<Duration> {
        let since = self.fonts_since.filter(|_| self.stage == Stage::Rest)?;
        Some(FONT_BUDGET.saturating_sub(since.elapsed()))
    }

    // -- what arrives -------------------------------------------------------------

    /// More of the page's own bytes.
    pub fn body(&mut self, bytes: &[u8], last: bool, out: &mut Vec<FromPage>) {
        if self.stage != Stage::Body {
            return;
        }
        let room = MAX_PAGE_BYTES.saturating_sub(self.body.len());
        self.body
            .extend_from_slice(bytes.get(..bytes.len().min(room)).unwrap_or_default());
        if last {
            let body = std::mem::take(&mut self.body);
            self.begin(&body, out);
        }
    }

    /// More of something it asked for.
    pub fn part(&mut self, id: NeedId, bytes: &[u8], last: bool, out: &mut Vec<FromPage>) {
        // What nobody waits for any more is late.
        let Some(w) = self.waiting.get_mut(&id) else {
            return;
        };
        if w.body.len() + bytes.len() > w.what.limit() {
            self.missing(id, out);
            return;
        }
        w.body.extend_from_slice(bytes);
        if last && let Some(w) = self.waiting.remove(&id) {
            self.take(w.what, Some(w.body), w.since);
            self.advance(out);
        }
    }

    /// Something it asked for is not to be had.
    pub fn missing(&mut self, id: NeedId, out: &mut Vec<FromPage>) {
        if let Some(w) = self.waiting.remove(&id) {
            self.take(w.what, None, w.since);
            self.advance(out);
        }
    }

    /// Make do with what is here.
    pub fn stop(&mut self, out: &mut Vec<FromPage>) {
        while let Some((_, w)) = self.waiting.pop_first() {
            self.take(w.what, None, w.since);
        }
        self.below.clear();
        self.advance(out);
        // What that asked for is not wanted either.
        while let Some((_, w)) = self.waiting.pop_first() {
            self.take(w.what, None, w.since);
            self.advance(out);
        }
    }

    /// Look at the clock: fonts that are not here by now are not coming.
    pub fn late(&mut self, out: &mut Vec<FromPage>) {
        if self.wakes() != Some(Duration::ZERO) {
            return;
        }
        let of_fonts = |w: &Waiting| matches!(w.what, What::Font(_) | What::InlineFonts);
        let gone: Vec<NeedId> = self
            .waiting
            .iter()
            .filter(|(_, w)| of_fonts(w))
            .map(|(id, _)| *id)
            .collect();
        self.fonts_since = None;
        for id in gone {
            if let Some(w) = self.waiting.remove(&id) {
                self.take(w.what, None, w.since);
            }
        }
        self.advance(out);
    }

    fn need(&mut self, what: What, need: Need, out: &mut Vec<FromPage>) {
        let id = NeedId(self.next);
        self.next = self.next.wrapping_add(1);
        let page = self.page;
        out.push(FromPage::Needs { page, id, need });
        self.waiting.insert(
            id,
            Waiting {
                what,
                body: Vec::new(),
                since: Instant::now(),
            },
        );
    }

    // -- the steps ----------------------------------------------------------------

    fn begin(&mut self, body: &[u8], out: &mut Vec<FromPage>) {
        self.stage = Stage::Rules;
        let text = || decode_html(body, self.content_type.as_deref());
        self.source = match self.shown {
            Shown::Page => text(),
            Shown::Text => format!(
                "<!doctype html><title>{}</title><body><pre>{}</pre>",
                escape(&self.name),
                escape(&text())
            ),
            Shown::Picture => {
                self.picture(body);
                self.title = plan(&self.source).title;
                self.stage = Stage::Whole;
                return;
            }
        };
        let plan = plan(&self.source);
        self.title = plan.title;
        self.links = plan.links;
        if !self.policy {
            self.styles = plan.styles;
            self.advance(out);
            return;
        }
        if let Some(href) = plan.base.and_then(|b| UrlText::new(b).ok()) {
            self.need(What::Base, Need::Base(href), out);
        }
        for style in plan.styles {
            match LongText::new(style.clone()) {
                Ok(text) => self.need(What::Style(style), Need::InlineStyle(text), out),
                // It cannot be asked about, so it is not used.
                Err(_) => {
                    self.res.blocked_inline.insert(style);
                }
            }
        }
        self.advance(out);
    }

    /// A page with nothing on it but a picture.
    fn picture(&mut self, body: &[u8]) {
        let Some((image, vector)) = images::decode_with_vector(body) else {
            self.source = cannot("This picture could not be read.");
            return;
        };
        let key = self.res.key("").unwrap_or_default();
        let (w, h) = (image.width, image.height);
        if let Some(v) = vector {
            self.res.vectors.insert(key.clone(), v);
        }
        self.source = format!(
            "<!doctype html><title>{} ({w} \u{d7} {h})</title>\
             <body style=\"margin: 0\"><img alt=\"\" style=\"display: block; max-width: 100%; \
             margin: 0 auto\" src=\"{}\">",
            escape(&self.name),
            escape(&key).replace('"', "&quot;"),
        );
        self.res.images.insert(key, image);
    }

    /// Take in an answer: the bytes, or none.
    fn take(&mut self, what: What, body: Option<Vec<u8>>, since: Instant) {
        match (what, body) {
            (What::Base, Some(url)) => {
                if let Ok(url) = String::from_utf8(url) {
                    self.res.base = Some(url);
                }
            }
            (What::Style(text), Some(_)) => self.styles.push(text),
            (What::Style(text), None) => {
                self.res.blocked_inline.insert(text);
            }
            (What::InlineSheets(urls), Some(_)) => {
                for url in urls {
                    if let Some(css) = inline_sheet(&url) {
                        self.sheet(url, css);
                    }
                }
            }
            (What::Sheet(url), Some(body)) => {
                let css = decode_html(&body, None);
                // A server that answers a stylesheet request with a page is not sending
                // a stylesheet.
                if !css.trim_start().starts_with('<') {
                    self.sheet(url, css);
                }
            }
            (What::InlinePictures(urls), Some(_)) => {
                for url in urls {
                    let picture = images::inline(&url);
                    self.keep(url, picture);
                }
            }
            (What::Picture(url), Some(body)) => {
                let picture = images::decode_with_vector(&body);
                self.keep(url, picture);
            }
            (What::InlineFonts, answer) => self.inline_fonts = Some(answer.is_some()),
            (What::Font(url), body) => {
                let optional = self.decls.iter().any(|d| {
                    d.display == FontDisplay::Optional && d.sources.iter().any(|s| s.url == url)
                });
                let late = optional && since.elapsed() > OPTIONAL_BUDGET;
                self.fonts.insert(url, body.filter(|_| !late));
            }
            _ => {}
        }
    }

    fn sheet(&mut self, key: String, css: String) {
        self.below
            .extend(import_urls(&css, &self.res.base_of_sheet(&key)));
        self.res.fetched.insert(key, css);
    }

    /// Keep a picture while there is room for its pixels.
    fn keep(
        &mut self,
        key: String,
        picture: Option<(
            Arc<px_paint::ImageData>,
            Option<Arc<px_image::svg::Document>>,
        )>,
    ) {
        let Some((image, vector)) = picture else {
            return;
        };
        self.pixels = self.pixels.saturating_add(image.rgba.len());
        if self.pixels > images::MAX_TOTAL_BYTES {
            return;
        }
        if let Some(v) = vector {
            self.res.vectors.insert(key.clone(), v);
        }
        self.res.images.insert(key, image);
    }

    /// Go on as far as that is possible without what is still on its way.
    fn advance(&mut self, out: &mut Vec<FromPage>) {
        while self.waiting.is_empty() {
            match self.stage {
                Stage::Body | Stage::Whole => return,
                Stage::Rules => {
                    self.stage = Stage::Sheets;
                    self.below = std::mem::take(&mut self.links);
                    let base = self.res.sheet_base();
                    for style in self.styles.drain(..) {
                        self.below.extend(import_urls(&style, &base));
                    }
                }
                Stage::Sheets => {
                    if !self.ask_for_sheets(out) {
                        self.stage = Stage::Rest;
                        self.ask_for_the_rest(out);
                    }
                }
                Stage::Rest => {
                    if !self.ask_for_fonts(out) {
                        self.stage = Stage::Whole;
                    }
                }
            }
        }
    }

    /// Ask for the next level of stylesheets. Returns whether there is one.
    fn ask_for_sheets(&mut self, out: &mut Vec<FromPage>) -> bool {
        let level = std::mem::take(&mut self.below);
        let (mut inline, mut any) = (Vec::new(), false);
        for href in level {
            let Some(key) = self.res.sheet_key(&href) else {
                continue;
            };
            if self.asked.len() >= MAX_SHEETS || !self.asked.insert(key.clone()) {
                continue;
            }
            any = true;
            if is_data_url(&key) {
                inline.push(key);
            } else if let Ok(url) = UrlText::new(key.clone()) {
                self.need(What::Sheet(key), Need::Sheet(url), out);
            }
        }
        if !inline.is_empty() {
            let what = What::InlineSheets(inline);
            if self.policy {
                self.need(what, Need::InlineSheets, out);
            } else {
                self.take(what, Some(Vec::new()), Instant::now());
            }
        }
        any
    }

    fn ask_for_the_rest(&mut self, out: &mut Vec<FromPage>) {
        let mut inline = Vec::new();
        for key in image_plan(&self.source, &self.res) {
            if is_data_url(&key) {
                inline.push(key);
            } else if let Ok(url) = UrlText::new(key.clone()) {
                self.need(What::Picture(key), Need::Picture(url), out);
            }
        }
        if !inline.is_empty() {
            let what = What::InlinePictures(inline);
            if self.policy {
                self.need(what, Need::InlinePictures, out);
            } else {
                self.take(what, Some(Vec::new()), Instant::now());
            }
        }
        self.decls = font_plan(&self.source, &self.res);
        if !self.decls.is_empty() {
            self.fonts_since = Some(Instant::now());
            let mut all = self.decls.iter().flat_map(|d| &d.sources);
            let any_inline = all.any(|s| is_data_url(&s.url));
            if self.inline_fonts.is_none() && any_inline {
                self.need(What::InlineFonts, Need::InlineFonts, out);
            }
            // Not while it is being asked whether those in the page may be used.
            if self.inline_fonts.is_some() || !any_inline {
                self.ask_for_fonts(out);
            }
        }
    }

    /// Put together the page's fonts from the files that are here, and ask for those
    /// that are missing for it: of each face the first source that can be used, so the
    /// second is asked for only when the first has failed. Returns whether there was more to
    /// do for them.
    fn ask_for_fonts(&mut self, out: &mut Vec<FromPage>) -> bool {
        if self.decls.is_empty() {
            return false;
        }
        let in_time = self.fonts_since.is_some();
        let (fonts, inline) = (&self.fonts, self.inline_fonts);
        let mut wanted = Vec::new();
        let mut fetch = |_: &FontFaceDecl, src: &FontSource| -> Option<Vec<u8>> {
            if is_data_url(&src.url) {
                return (inline == Some(true))
                    .then(|| decode(&src.url, MAX_FONT_BYTES))
                    .flatten()
                    .map(|d| d.body);
            }
            if let Some(known) = fonts.get(&src.url) {
                return known.clone();
            }
            wanted.push(src.url.clone());
            None
        };
        let found = build_page_fonts(&self.decls, &mut fetch);
        if wanted.is_empty() {
            self.res.fonts = Arc::new(found);
            return false;
        }
        for raw in wanted {
            let url = self.res.key(&raw).and_then(|k| UrlText::new(k).ok());
            match url.filter(|_| in_time) {
                Some(url) => self.need(What::Font(raw), Need::Font(url), out),
                None => {
                    self.fonts.insert(raw, None);
                }
            }
        }
        true
    }
}
