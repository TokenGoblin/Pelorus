//! Picking files for a page (ADR 077), or one with the reader's bookmarks (ADR 106).
//!
//! A page asks, and only after the reader has done something in it. The panel is the
//! window's, folders are listed and files read beside it ([`px_store::files`]), and the
//! page is told of what was picked. That somebody looked, where files are and what else
//! there is stays here.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Chunk, FileFacts, MAX_CHUNK_BYTES, MAX_OFFERED, Offer, Raw, ShortText, TitleText, ToPage,
};
use px_store::files::{self, Found, Whole};
use px_ui::input::Brought;
use px_ui::picker::{Item, PickerAct, PickerView};
use px_ui::places::PlacesTab;
use px_ui::text::sanitize;

use super::Shell;
use super::pages::{DocId, Errand};
use crate::nav::Location;

/// The most that is read for a page at once.
const MOST: u64 = 200 << 20;

/// What a page asks files of, as `accept` says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Kinds(Vec<String>);

/// The media types of files, by how their names end. Another one has none, as a page is
/// told.
const KINDS: &[(&str, &str)] = &[
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("jfif", "image/jpeg"),
    ("png", "image/png"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("bmp", "image/bmp"),
    ("svg", "image/svg+xml"),
    ("heic", "image/heic"),
    ("heif", "image/heif"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mov", "video/quicktime"),
    ("webm", "video/webm"),
    ("mkv", "video/x-matroska"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("ogg", "audio/ogg"),
    ("wav", "audio/wav"),
    ("flac", "audio/flac"),
    ("pdf", "application/pdf"),
    ("txt", "text/plain"),
    ("csv", "text/csv"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("json", "application/json"),
    ("xml", "text/xml"),
    ("zip", "application/zip"),
    ("doc", "application/msword"),
    ("xls", "application/vnd.ms-excel"),
    ("ppt", "application/vnd.ms-powerpoint"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
];

fn kind_of(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map_or("", |(_, e)| e);
    let known = KINDS.iter().find(|k| k.0.eq_ignore_ascii_case(end));
    known.map_or("", |k| k.1)
}

impl Kinds {
    fn of(accept: &str) -> Kinds {
        let all = accept.split(',').map(|k| k.trim().to_ascii_lowercase());
        let all: Vec<String> = all.filter(|k| !k.is_empty()).collect();
        if all.iter().any(|k| k == "*/*" || k == "*") {
            return Kinds::default();
        }
        Kinds(all)
    }

    fn has(&self, name: &str) -> bool {
        let (name, kind) = (name.to_lowercase(), kind_of(name));
        let one = |k: &String| match k.strip_suffix('*') {
            _ if k.starts_with('.') => name.ends_with(k.as_str()),
            Some(group) => !kind.is_empty() && kind.starts_with(group),
            None => k == kind,
        };
        self.0.is_empty() || self.0.iter().any(one)
    }

    /// Whether it is pictures and nothing else that are asked for.
    fn is_pictures(&self) -> bool {
        let picture = |k: &String| {
            k.starts_with("image/")
                || k.strip_prefix('.')
                    .is_some_and(|_| kind_of(k).starts_with("image/"))
        };
        !self.0.is_empty() && self.0.iter().all(picture)
    }
}

/// What was done beside the window.
enum Done {
    Listed(PathBuf, std::io::Result<Vec<Found>>),
    Read(std::io::Result<Vec<Whole>>),
}

/// Files that the reader holds over a page, or has let go of there.
pub(super) struct Held {
    doc: DocId,
    paths: Vec<PathBuf>,
    /// Whether the reader has let go of them, before which nothing of them is a page's.
    let_go: bool,
    takes: bool,
    coming: Option<Receiver<Done>>,
}

/// Files are being picked.
pub(super) struct Picking {
    /// For this page, or for the reader's own bookmarks (ADR 106).
    doc: Option<DocId>,
    many: bool,
    kinds: Kinds,
    /// Those of other kinds are listed too.
    every: bool,
    folder: PathBuf,
    all: std::io::Result<Vec<Found>>,
    /// Which of them are listed.
    listed: Vec<usize>,
    /// What is on its way.
    coming: Option<Receiver<Done>>,
}

fn size_of(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => {
            let tenths = bytes / 100_000;
            format!("{}.{} MB", tenths / 10, tenths % 10)
        }
        _ => {
            let tenths = bytes / 100_000_000;
            format!("{}.{} GB", tenths / 10, tenths % 10)
        }
    }
}

/// Do something with files beside the window, which goes on meanwhile.
fn beside(work: impl FnOnce() -> Done + Send + 'static) -> Option<Receiver<Done>> {
    let (out, back) = channel();
    let made = std::thread::Builder::new()
        .name("files".into())
        .spawn(move || {
            // Nobody waits any more when the panel was closed.
            let _ = out.send(work());
        });
    made.is_ok().then_some(back)
}

fn read_all(paths: &[PathBuf]) -> std::io::Result<Vec<Whole>> {
    let mut left = MOST;
    let mut all = Vec::new();
    for path in paths {
        let one = files::read(path, left)?;
        left = left.saturating_sub(u64::try_from(one.bytes.len()).unwrap_or(u64::MAX));
        all.push(one);
    }
    Ok(all)
}

impl Shell {
    /// A page asks for files.
    pub(super) fn choose(&mut self, doc: DocId, many: bool, accept: &str) {
        if self.picking.is_some() {
            return;
        }
        let kinds = Kinds::of(accept);
        let last = self.files_from.clone();
        let Some(folder) = last.or_else(|| files::begin(kinds.is_pictures())) else {
            return;
        };
        self.pick(Some(doc), many, kinds, folder);
    }

    /// The reader wants bookmarks from a file.
    pub(super) fn choose_bookmarks(&mut self) {
        if self.picking.is_some() {
            return;
        }
        let last = self.files_from.clone();
        let saved = || self.net.downloads().map(std::path::Path::to_path_buf);
        let Some(folder) = last.or_else(saved).or_else(|| files::begin(false)) else {
            return;
        };
        self.pick(None, false, Kinds::of(".html,.htm"), folder);
    }

    fn pick(&mut self, doc: Option<DocId>, many: bool, kinds: Kinds, folder: PathBuf) {
        self.picking = Some(Picking {
            doc,
            many,
            kinds,
            every: false,
            folder: folder.clone(),
            all: Ok(Vec::new()),
            listed: Vec::new(),
            coming: None,
        });
        self.list_folder(folder);
    }

    fn list_folder(&mut self, folder: PathBuf) {
        if let Some(p) = &mut self.picking {
            p.coming = beside(move || {
                let all = files::list(&folder);
                Done::Listed(folder, all)
            });
        }
    }

    /// Say in the panel what there is to pick from.
    fn show_files(&mut self) {
        let Some(p) = &mut self.picking else { return };
        let (doc, many) = (p.doc, p.many);
        let fits = |f: &Found| f.is_folder || p.every || p.kinds.has(&f.name);
        let all = p.all.as_deref().unwrap_or_default();
        let listed = all.iter().enumerate().filter(|(_, f)| fits(f));
        let (listed, list): (Vec<usize>, Vec<Item>) = listed
            .map(|(i, f)| {
                let item = Item {
                    name: sanitize(&f.name),
                    is_folder: f.is_folder,
                    size: if f.is_folder {
                        String::new()
                    } else {
                        size_of(f.size)
                    },
                };
                (i, item)
            })
            .unzip();
        let about = match (&p.all, list.is_empty()) {
            (Err(_), _) => px_brand::ui::FOLDER_UNREADABLE,
            (Ok(_), true) if doc.is_none() => px_brand::ui::NO_BOOKMARKS_THERE,
            (Ok(_), true) => px_brand::ui::NO_FILES,
            (Ok(_), false) if doc.is_none() => px_brand::ui::PICK_BOOKMARKS_ABOUT,
            (Ok(_), false) => px_brand::ui::FILES_ABOUT,
        };
        p.listed = listed;
        let mut view = PickerView {
            title: String::new(),
            folder: sanitize(&p.folder.to_string_lossy()),
            about: about.to_string(),
            list,
            many,
            every: (!p.kinds.0.is_empty()).then_some(p.every),
            has_above: files::above(&p.folder).is_some(),
        };
        view.title = match doc {
            Some(doc) if many => self.who_asks(doc) + px_brand::ui::WANTS_FILES,
            Some(doc) => self.who_asks(doc) + px_brand::ui::WANTS_FILE,
            None => px_brand::ui::PICK_BOOKMARKS.to_string(),
        };
        self.chrome.set_picker(Some(view), &self.font);
    }

    /// The site of a page, as the reader is told who asks for something. What is before the
    /// name that its owner registered may be somebody else's, and is left out.
    fn who_asks(&mut self, doc: DocId) -> String {
        let host = match self.place_of(doc).map(|t| t.loc) {
            Some(Location::Web(url)) => px_websec::origin::Url::parse(&url)
                .and_then(|u| u.host().map(px_websec::origin::Host::serialize)),
            _ => None,
        };
        let own = host.map(|h| crate::nav::parts_of(&h).1.to_string());
        own.unwrap_or_else(|| px_brand::ui::THIS_PAGE.to_string())
    }

    /// A page puts something on the clipboard. Whatever its button said, the reader is told
    /// what is there now.
    pub(super) fn clip(&mut self, doc: DocId, text: String) {
        let who = self.who_asks(doc);
        self.words = Some(sanitize(&px_brand::ui::clipped(&who, &text)));
        self.errands.push(Errand::Copy(text));
    }

    /// What the reader does in the panel.
    pub(super) fn files(&mut self, act: PickerAct) {
        let Some(p) = &mut self.picking else { return };
        match act {
            PickerAct::Cancel => self.no_files(),
            PickerAct::Above => {
                if let Some(folder) = files::above(&p.folder) {
                    self.list_folder(folder);
                }
            }
            PickerAct::Open(i) => {
                let all = p.all.as_deref().unwrap_or_default();
                let found = p.listed.get(i).and_then(|i| all.get(*i));
                if let Some(f) = found.filter(|f| f.is_folder) {
                    let folder = p.folder.join(&f.os_name);
                    self.list_folder(folder);
                }
            }
            PickerAct::Every(every) => {
                p.every = every;
                self.show_files();
            }
            PickerAct::Pick(which) => {
                let all = p.all.as_deref().unwrap_or_default();
                let found = which.iter().filter_map(|i| all.get(*p.listed.get(*i)?));
                let paths: Vec<PathBuf> = found
                    .filter(|f| !f.is_folder)
                    .map(|f| p.folder.join(&f.os_name))
                    .collect();
                self.files_from = Some(p.folder.clone());
                p.coming = beside(move || Done::Read(read_all(&paths)));
            }
        }
    }

    /// Whoever asked gets nothing.
    fn no_files(&mut self) {
        if let Some(p) = self.picking.take() {
            self.chrome.set_picker(None, &self.font);
            let Some(doc) = p.doc else {
                self.show_places(PlacesTab::Bookmarks);
                return;
            };
            self.pages.tell(ToPage::Picked {
                page: doc.page(),
                begins: None,
                bytes: Raw::default(),
                last: true,
            });
        }
    }

    /// Take in what was done beside the window. Returns whether there was anything.
    pub(super) fn look_at_files(&mut self) -> bool {
        let brought = self.look_at_brought();
        let Some(p) = &self.picking else {
            return brought;
        };
        let gone = |doc: DocId| !self.docs.contains_key(&doc) || !self.is_in_active(doc);
        if p.doc.is_some_and(gone) {
            // Its page is gone, or another is in front of it.
            self.no_files();
            return true;
        }
        let Some(p) = &mut self.picking else {
            return false;
        };
        let doc = p.doc;
        let Some(done) = p.coming.as_ref().and_then(|c| c.try_recv().ok()) else {
            return false;
        };
        p.coming = None;
        match done {
            Done::Listed(folder, all) => {
                (p.folder, p.all) = (folder, all);
                self.show_files();
            }
            Done::Read(Ok(all)) => {
                self.picking = None;
                self.chrome.set_picker(None, &self.font);
                match doc {
                    Some(doc) => self.give_files(doc, all),
                    None => {
                        let file = all.first().map(|f| f.bytes.as_slice());
                        self.shared.library().bring(&self.net, file);
                        self.show_places(PlacesTab::Bookmarks);
                    }
                }
            }
            Done::Read(Err(_)) if doc.is_none() => {
                self.shared.library().bring(&self.net, None);
                self.no_files();
            }
            Done::Read(Err(e)) => {
                let too_large = e.kind() == std::io::ErrorKind::FileTooLarge;
                let words = if too_large {
                    px_brand::ui::FILES_TOO_LARGE
                } else {
                    px_brand::ui::FILE_UNREADABLE
                };
                self.no_files();
                self.words = Some(words.to_string());
            }
        }
        true
    }

    fn give_files(&mut self, doc: DocId, all: Vec<Whole>) {
        let page = doc.page();
        for file in all {
            let mut begins = Some(FileFacts {
                kind: ShortText::truncated(kind_of(&file.name).to_string()),
                name: TitleText::truncated(file.name),
                modified_ms: file.modified_ms,
            });
            let mut bytes = file.bytes;
            while begins.is_some() || !bytes.is_empty() {
                let rest = bytes.split_off(bytes.len().min(MAX_CHUNK_BYTES));
                let Ok(piece) = Chunk::new(std::mem::replace(&mut bytes, rest)) else {
                    break;
                };
                self.pages.tell(ToPage::Picked {
                    page,
                    begins: begins.take(),
                    bytes: piece,
                    last: false,
                });
            }
        }
        self.pages.tell(ToPage::Picked {
            page,
            begins: None,
            bytes: Raw::default(),
            last: true,
        });
    }

    // -- files of other programs ---------------------------------------------------

    /// The reader brings files from another program (ADR 091).
    pub(super) fn bring(&mut self, what: &Brought) {
        // What was let go of is still being read.
        if self.brought.as_ref().is_some_and(|b| b.coming.is_some()) {
            return;
        }
        let (at, paths, offer) = match what {
            Brought::Over(at, paths) => (*at, paths, Offer::Over),
            Brought::LetGo(at, paths) => (*at, paths, Offer::LetGo),
            Brought::Gone => return self.bring_nothing(),
        };
        let busy = self.picking.is_some() || self.chrome.saying().is_open();
        let top = self.active_doc_id();
        let on = top.filter(|_| !busy && !paths.is_empty() && self.chrome.is_page_point(at));
        let Some(top) = on else {
            return self.bring_nothing();
        };
        let (doc, point) = self.page_at(top, self.in_view(at));
        if self.brought.as_ref().is_some_and(|b| b.doc != doc) {
            self.bring_nothing();
        }
        let kinds = paths.iter().take(MAX_OFFERED).map(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            ShortText::truncated(kind_of(&name).to_string())
        });
        let kinds = Bounded::truncated(kinds.collect());
        let takes = self.brought.as_ref().is_some_and(|b| b.takes);
        self.brought = Some(Held {
            doc,
            paths: paths.clone(),
            let_go: offer == Offer::LetGo,
            takes,
            coming: None,
        });
        self.pages.tell(ToPage::Offered {
            page: doc.page(),
            point,
            kinds,
            offer,
        });
    }

    fn bring_nothing(&mut self) {
        if let Some(b) = self.brought.take() {
            self.errands.push(Errand::Takes(false));
            self.pages.tell(ToPage::Offered {
                page: b.doc.page(),
                point: (0, 0),
                kinds: Bounded::truncated(Vec::new()),
                offer: Offer::Gone,
            });
        }
    }

    /// A page says whether it would take what is held over it, or does.
    pub(super) fn takes(&mut self, doc: DocId, takes: bool, last: bool) {
        let Some(b) = self.brought.as_mut().filter(|b| b.doc == doc) else {
            return;
        };
        if last && !b.let_go {
            return;
        }
        b.takes = takes;
        if !last {
            self.errands.push(Errand::Takes(takes));
            return;
        }
        if takes && b.coming.is_none() {
            let paths = std::mem::take(&mut b.paths);
            b.coming = beside(move || Done::Read(read_all(&paths)));
        } else if !takes {
            self.brought = None;
            self.words = Some(px_brand::ui::NOT_FOR_FILES.to_string());
            self.errands.push(Errand::Redraw);
        }
    }

    fn look_at_brought(&mut self) -> bool {
        let coming = self.brought.as_ref().and_then(|b| b.coming.as_ref());
        let Some(Done::Read(read)) = coming.and_then(|c| c.try_recv().ok()) else {
            return false;
        };
        let Some(b) = self.brought.take() else {
            return false;
        };
        if !self.docs.contains_key(&b.doc) {
            return true;
        }
        let (all, words) = match read {
            Ok(all) => {
                // It is said who has them, as the panel does.
                let who = self.who_asks(b.doc);
                (all, format!("{who}{}", px_brand::ui::HAS_FILES))
            }
            Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => {
                (Vec::new(), px_brand::ui::FILES_TOO_LARGE.to_string())
            }
            Err(_) => (Vec::new(), px_brand::ui::FILE_UNREADABLE.to_string()),
        };
        self.words = Some(words);
        self.give_files(b.doc, all);
        true
    }

    /// Whether something is being done with files beside the window.
    pub(super) fn waits_for_files(&self) -> bool {
        let brought = self.brought.as_ref().and_then(|b| b.coming.as_ref());
        brought.is_some() || self.picking.as_ref().is_some_and(|p| p.coming.is_some())
    }

    /// Where the reader is taken to pick files, instead of their own folders.
    #[cfg(feature = "testing")]
    pub fn pick_files_from(&mut self, folder: &std::path::Path) {
        self.files_from = Some(folder.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_page_asks_for_is_what_is_listed() {
        let k = Kinds::of(" image/*, .PDF ,text/csv");
        for yes in ["a.jpg", "B.PNG", "c.pdf", "d.csv", "e.HEIC"] {
            assert!(k.has(yes), "{yes}");
        }
        for no in ["a.txt", "pdf", "jpg", "f.mp4", "noending"] {
            assert!(!k.has(no), "{no}");
        }
        assert!(Kinds::of("").has("anything") && Kinds::of("*/*").has("x.y"));
        assert!(Kinds::of(".jpg,image/png").is_pictures());
        assert!(!k.is_pictures() && !Kinds::of("").is_pictures());
    }

    #[test]
    fn sizes_are_said_in_round_numbers() {
        let all = [0, 999, 1001, 2_449_999, 3_000_000_000].map(size_of);
        assert_eq!(all, ["0 B", "999 B", "2 KB", "2.4 MB", "3.0 GB"]);
    }
}
