//! System font discovery as a pure scan over an injected [`DirReader`].
//!
//! `/CLAUDE.md` allows filesystem access only in px-broker and px-store, so this
//! module never touches `std::fs`. It asks a [`DirReader`] for directory listings,
//! metadata and bytes; px-broker supplies the real one (`system_fonts` there) and
//! tests supply an in-memory fake. No fontconfig, no DirectWrite (ADR 036 (f)).
//!
//! # Bounds (hostile disks, hostile files)
//!
//! [`ScanLimits`]: directory depth, files examined, directories visited, bytes per
//! file, total bytes read, faces kept, and name length. A file or directory over a
//! bound is skipped, never an error; a scan that hits a global cap stops and keeps
//! what it has. Symlinks are **never followed** (the reader reports them as
//! [`EntryKind::Symlink`] and the scan skips them), so a link cannot lead out of
//! the tree. Directory entries are sorted by name before use, so the result
//! order is a pure function of the tree and not of the OS's listing order.
//!
//! # What is read
//!
//! `.ttf`, `.otf`, `.ttc` (and `.otc`; extension matched ASCII case-insensitively).
//! Of each file only what is asked for: its directory, and of each face the `name` table (family, subfamily, typographic family and
//! subfamily, full name), `OS/2.usWeightClass` and `fsSelection`, `head.macStyle`.
//! Every read goes through bounds-checked helpers; hostile bytes give a skipped
//! face. Faces are not validated beyond that: a system face is never handed to
//! the deterministic render path (see the registry documentation).
//!
//! # Preference lists
//!
//! [`GenericFamily::preferences`] are our own data, in order; fontconfig aliases
//! are not interpreted. [`SystemFonts::resolve_generic`] returns the first
//! preference that is installed.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::cmap::Cmap;
use crate::sfnt::{Span, u16_at, u32_at};

/// What a directory entry is. Symlinks are reported as such, never resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// What [`DirReader::metadata`] knows about a path (without following links).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub kind: EntryKind,
    pub len: u64,
}

/// The only way the scan reaches a file system.
pub trait DirReader {
    /// The names (not paths) of the entries of `dir`. Order is not relied on.
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<String>>;
    /// The kind and length of `path`, **not** following a symlink.
    fn metadata(&self, path: &Path) -> io::Result<Meta>;
    /// At most `max_len` bytes of the file; `Err` if it is longer (so a reader
    /// never allocates more than the cap).
    fn read_bytes(&self, path: &Path, max_len: u64) -> io::Result<Vec<u8>>;
    /// The file, to read parts of it.
    fn open(&self, path: &Path) -> io::Result<Box<dyn FontFile>>;
}

/// An open font file, read in parts: a scan needs little of what a computer's fonts hold.
pub trait FontFile {
    /// The `len` bytes from `offset`, or as many as there are.
    fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>>;
}

/// Caps on one scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanLimits {
    /// Deepest directory below a root that is entered (the root is depth 0).
    pub max_depth: u32,
    /// Most directories listed in total.
    pub max_dirs: u32,
    /// Most directory entries examined in total.
    pub max_files: u32,
    /// Largest font file read, in bytes.
    pub max_file_bytes: u64,
    /// Most bytes read in total.
    pub max_total_bytes: u64,
    /// Most faces kept.
    pub max_faces: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        ScanLimits {
            max_depth: 8,
            max_dirs: 4096,
            max_files: 20_000,
            max_file_bytes: 64 * 1024 * 1024,
            max_total_bytes: 1024 * 1024 * 1024,
            max_faces: 8192,
        }
    }
}

/// Longest family or style string kept, in `char`s.
pub const MAX_NAME_CHARS: usize = 128;
/// Most stretches of characters remembered of one face.
pub const MAX_RANGES: usize = 16_384;
/// Largest table read by a scan, in bytes.
pub const MAX_TABLE_BYTES: usize = 8 * 1024 * 1024;
/// Most faces read from one collection.
pub const MAX_FACES_PER_FILE: u32 = 64;

/// One installed face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemFace {
    pub path: PathBuf,
    /// Index within a collection (0 for a single font).
    pub index: u32,
    /// The family to match: the typographic family (name ID 16) if present,
    /// else the family (ID 1).
    pub family: String,
    /// The style name (ID 17, else ID 2), such as `Bold Italic`.
    pub style: String,
    /// The legacy family (ID 1), which differs from `family` for fonts such as
    /// `Foo Light` filed under `Foo`.
    pub legacy_family: String,
    /// `OS/2.usWeightClass`, 100..=900 (400, or 700 by `head.macStyle`, when the table is
    /// missing).
    pub weight: u16,
    pub italic: bool,
    /// The characters its `cmap` has an entry for.
    pub covers: Coverage,
}

/// Which characters a face has, near enough: a face is asked again before one of its
/// glyphs is drawn.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Coverage(std::sync::Arc<[(u32, u32)]>);

impl Coverage {
    #[must_use]
    pub fn has(&self, c: char) -> bool {
        let c = u32::from(c);
        let i = self.0.partition_point(|r| r.1 < c);
        self.0.get(i).is_some_and(|r| r.0 <= c)
    }
}

impl std::fmt::Debug for Coverage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Coverage({} ranges)", self.0.len())
    }
}

/// Families to look in, in order, for a character that no font the page asked for has.
/// Symbols first, since those are asked for most and other fonts draw them by the way;
/// then the scripts. Whatever else is installed comes after these.
const FALLBACKS: &[&str] = &[
    "Noto Sans",
    "Segoe UI",
    "Noto Sans Symbols",
    "Noto Sans Symbols 2",
    "Noto Sans Symbols2",
    "Noto Sans Math",
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "DejaVu Sans",
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans SC",
    "Noto Sans JP",
    "Noto Sans KR",
    "Source Han Sans SC",
    "Microsoft YaHei",
    "Yu Gothic UI",
    "Yu Gothic",
    "Malgun Gothic",
    "Microsoft JhengHei",
    "WenQuanYi Micro Hei",
    "WenQuanYi Zen Hei",
    "Nirmala UI",
    "Leelawadee UI",
    "Ebrima",
    "Gadugi",
    "Liberation Sans",
    "FreeSans",
    "Symbola",
];

/// Families that have a glyph for nearly everything, and none to read: the very last.
const LAST_RESORTS: &[&str] = &["Unifont", "Last Resort", "LastResort"];

/// The CSS generic families with preference lists of our own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenericFamily {
    Serif,
    SansSerif,
    Monospace,
    Cursive,
    Fantasy,
    SystemUi,
}

impl GenericFamily {
    /// Parse a CSS keyword (ASCII case-insensitive).
    pub fn from_keyword(s: &str) -> Option<GenericFamily> {
        const TABLE: [(&str, GenericFamily); 6] = [
            ("serif", GenericFamily::Serif),
            ("sans-serif", GenericFamily::SansSerif),
            ("monospace", GenericFamily::Monospace),
            ("cursive", GenericFamily::Cursive),
            ("fantasy", GenericFamily::Fantasy),
            ("system-ui", GenericFamily::SystemUi),
        ];
        TABLE
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(s))
            .map(|(_, g)| *g)
    }

    /// Family names, most preferred first. Windows names, then common Linux
    /// ones; all that are installed are candidates, the first wins.
    pub fn preferences(self) -> &'static [&'static str] {
        match self {
            GenericFamily::SansSerif => &[
                "Segoe UI",
                "Arial",
                "Helvetica",
                "Liberation Sans",
                "DejaVu Sans",
                "Noto Sans",
                "Roboto",
                "Open Sans",
                "Ubuntu",
                "Cantarell",
                "FreeSans",
            ],
            GenericFamily::Serif => &[
                "Times New Roman",
                "Georgia",
                "Liberation Serif",
                "DejaVu Serif",
                "Noto Serif",
                "Times",
                "FreeSerif",
            ],
            GenericFamily::Monospace => &[
                "Consolas",
                "Cascadia Mono",
                "Courier New",
                "Liberation Mono",
                "DejaVu Sans Mono",
                "Noto Sans Mono",
                "Ubuntu Mono",
                "FreeMono",
            ],
            GenericFamily::Cursive => &[
                "Comic Sans MS",
                "Segoe Script",
                "Comic Neue",
                "URW Chancery L",
                "Z003",
                "Lucida Handwriting",
            ],
            GenericFamily::Fantasy => &["Impact", "Papyrus", "Copperplate", "Haettenschweiler"],
            GenericFamily::SystemUi => &[
                "Segoe UI",
                "Cantarell",
                "Ubuntu",
                "Noto Sans",
                "Roboto",
                "DejaVu Sans",
                "Liberation Sans",
                "Arial",
            ],
        }
    }
}

/// The installed faces, in deterministic scan order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemFonts {
    faces: Vec<SystemFace>,
}

/// Host operating system, for [`default_roots`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Windows,
}

/// The directories to scan, in order, given an environment lookup.
///
/// Linux: `/usr/share/fonts`, `/usr/local/share/fonts`, `$HOME/.local/share/fonts`
/// (or `$XDG_DATA_HOME/fonts`), `$HOME/.fonts`, then `<dir>/fonts` for each entry
/// of `$XDG_DATA_DIRS`. Windows: `%SystemRoot%\Fonts`, `%LOCALAPPDATA%\Microsoft\
/// Windows\Fonts`. Duplicates are dropped, first occurrence kept. (The Windows
/// branch is untested on Windows here; it is a pure function of the lookup and
/// is unit-tested with a fake one.)
pub fn default_roots(platform: Platform, env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    let nonempty = |k: &str| env(k).filter(|v| !v.is_empty());
    match platform {
        Platform::Linux => {
            push(PathBuf::from("/usr/share/fonts"));
            push(PathBuf::from("/usr/local/share/fonts"));
            if let Some(x) = nonempty("XDG_DATA_HOME") {
                push(Path::new(&x).join("fonts"));
            } else if let Some(h) = nonempty("HOME") {
                push(Path::new(&h).join(".local/share/fonts"));
            }
            if let Some(h) = nonempty("HOME") {
                push(Path::new(&h).join(".fonts"));
            }
            if let Some(dirs) = nonempty("XDG_DATA_DIRS") {
                for d in dirs.split(':').filter(|d| !d.is_empty()) {
                    push(Path::new(d).join("fonts"));
                }
            }
        }
        Platform::Windows => {
            if let Some(r) = nonempty("SystemRoot") {
                push(Path::new(&r).join("Fonts"));
            }
            if let Some(l) = nonempty("LOCALAPPDATA") {
                push(
                    Path::new(&l)
                        .join("Microsoft")
                        .join("Windows")
                        .join("Fonts"),
                );
            }
        }
    }
    out
}

impl SystemFace {
    /// How far this is from a weight and a slant.
    fn distance(&self, weight: u16, italic: bool) -> u32 {
        let w = i32::from(self.weight) - i32::from(weight);
        w.unsigned_abs() + if self.italic == italic { 0 } else { 1000 }
    }
}

impl SystemFonts {
    /// Scan `roots` in order. Deterministic: same tree, same result.
    pub fn scan(reader: &dyn DirReader, roots: &[PathBuf], limits: &ScanLimits) -> SystemFonts {
        let mut st = Scan {
            reader,
            limits,
            dirs: 0,
            files: 0,
            bytes: 0,
            faces: Vec::new(),
        };
        for root in roots {
            if st.exhausted() {
                break;
            }
            // Iterative depth-first walk. The stack is pushed in reverse sorted
            // order so entries pop in sorted order.
            let mut stack: Vec<(PathBuf, u32)> = vec![(root.clone(), 0)];
            while let Some((dir, depth)) = stack.pop() {
                if st.exhausted() {
                    break;
                }
                st.visit_dir(&dir, depth, &mut stack);
            }
        }
        SystemFonts { faces: st.faces }
    }

    pub fn faces(&self) -> &[SystemFace] {
        &self.faces
    }

    pub fn len(&self) -> usize {
        self.faces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// The best face of `family` (ASCII case-insensitive, against both the
    /// typographic and the legacy family) for a weight and slant: smallest
    /// weight distance, an italic mismatch costing 1000, ties to scan order.
    pub fn best_match(&self, family: &str, weight: u16, italic: bool) -> Option<&SystemFace> {
        self.faces
            .iter()
            .filter(|f| {
                f.family.eq_ignore_ascii_case(family)
                    || f.legacy_family.eq_ignore_ascii_case(family)
            })
            .min_by_key(|f| f.distance(weight, italic))
    }

    /// The faces that have `c`, one of a family, in the order to try them.
    pub fn having(&self, c: char, weight: u16, italic: bool) -> Vec<&SystemFace> {
        let mut out: Vec<(usize, &SystemFace)> = Vec::new();
        let pictured = crate::emoji::is_picture(c);
        for f in self.faces.iter().filter(|f| f.covers.has(c)) {
            let named = FALLBACKS
                .iter()
                .position(|n| f.family.eq_ignore_ascii_case(n));
            // Another font may have a plain drawing of it.
            let named = if pictured && f.family.contains("Emoji") {
                Some(0)
            } else {
                named.map(|n| n + 1)
            };
            let last = LAST_RESORTS.iter().any(|n| f.family.starts_with(n));
            let rank = named.unwrap_or(FALLBACKS.len() + 1 + usize::from(last));
            let far = |f: &SystemFace| f.distance(weight, italic);
            match out.iter_mut().find(|(_, o)| o.family == f.family) {
                Some((_, o)) if far(f) < far(o) => *o = f,
                Some(_) => {}
                None => out.push((rank, f)),
            }
        }
        out.sort_by_key(|(rank, _)| *rank);
        out.into_iter().map(|(_, f)| f).collect()
    }

    /// The face for a generic family: the first installed entry of its
    /// preference list, regular weight, upright.
    pub fn resolve_generic(&self, g: GenericFamily) -> Option<&SystemFace> {
        g.preferences()
            .iter()
            .find_map(|name| self.best_match(name, 400, false))
    }

    /// A family name or a generic keyword.
    pub fn lookup(&self, name: &str, weight: u16, italic: bool) -> Option<&SystemFace> {
        match GenericFamily::from_keyword(name) {
            Some(g) => self.resolve_generic(g),
            None => self.best_match(name, weight, italic),
        }
    }
}

struct Scan<'a> {
    reader: &'a dyn DirReader,
    limits: &'a ScanLimits,
    dirs: u32,
    files: u32,
    bytes: u64,
    faces: Vec<SystemFace>,
}

impl Scan<'_> {
    fn exhausted(&self) -> bool {
        self.dirs >= self.limits.max_dirs
            || self.files >= self.limits.max_files
            || self.bytes >= self.limits.max_total_bytes
            || self.faces.len() >= self.limits.max_faces
    }

    fn visit_dir(&mut self, dir: &Path, depth: u32, stack: &mut Vec<(PathBuf, u32)>) {
        self.dirs += 1;
        let Ok(mut names) = self.reader.list_dir(dir) else {
            return;
        };
        names.sort();
        names.dedup();
        let mut subdirs: Vec<PathBuf> = Vec::new();
        for name in names {
            // The directory cap was charged when this directory was entered, so
            // it does not cut short a directory already being read.
            if self.files >= self.limits.max_files
                || self.bytes >= self.limits.max_total_bytes
                || self.faces.len() >= self.limits.max_faces
            {
                break;
            }
            self.files += 1;
            // A name with a separator or a dot-dot would step outside `dir`.
            if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
                continue;
            }
            let path = dir.join(&name);
            let Ok(meta) = self.reader.metadata(&path) else {
                continue;
            };
            match meta.kind {
                EntryKind::Dir => {
                    if depth < self.limits.max_depth {
                        subdirs.push(path);
                    }
                }
                EntryKind::File => {
                    if is_font_extension(&name) {
                        self.read_font(&path, meta.len);
                    }
                }
                EntryKind::Symlink | EntryKind::Other => {}
            }
        }
        for d in subdirs.into_iter().rev() {
            stack.push((d, depth + 1));
        }
    }

    fn read_font(&mut self, path: &Path, len: u64) {
        if len > self.limits.max_file_bytes {
            return;
        }
        let Ok(file) = self.reader.open(path) else {
            return;
        };
        let mut parts = Parts {
            file,
            head: Vec::new(),
            read: 0,
            left: self.limits.max_total_bytes.saturating_sub(self.bytes),
        };
        let faces = faces_of(&mut parts);
        self.bytes = self.bytes.saturating_add(parts.read);
        for (index, face) in faces {
            if self.faces.len() >= self.limits.max_faces {
                break;
            }
            self.faces.push(SystemFace {
                path: path.to_owned(),
                index,
                family: face.family,
                style: face.style,
                legacy_family: face.legacy_family,
                weight: face.weight,
                italic: face.italic,
                covers: face.covers,
            });
        }
    }
}

fn is_font_extension(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ["ttf", "otf", "ttc", "otc"]
        .iter()
        .any(|e| e.eq_ignore_ascii_case(ext))
}

/// What the name/OS/2/head tables of one face say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceInfo {
    pub family: String,
    pub legacy_family: String,
    pub style: String,
    pub weight: u16,
    pub italic: bool,
    pub covers: Coverage,
}

/// Where the bytes of a font come from.
trait Source {
    /// The `len` bytes from `offset`; `None` if the font is shorter.
    fn get(&mut self, offset: usize, len: usize) -> Option<Cow<'_, [u8]>>;
}

impl Source for &[u8] {
    fn get(&mut self, offset: usize, len: usize) -> Option<Cow<'_, [u8]>> {
        let part = <[u8]>::get(self, offset..offset.checked_add(len)?)?;
        Some(Cow::Borrowed(part))
    }
}

/// A file read in parts: its start once, since the directories are there, and every table
/// asked for.
struct Parts {
    file: Box<dyn FontFile>,
    head: Vec<u8>,
    read: u64,
    /// How many more bytes the scan may read.
    left: u64,
}

/// How much of a file is read at first: the directory of any font has fewer tables.
const HEAD_BYTES: usize = 2048;

impl Parts {
    fn fetch(&mut self, offset: usize, len: usize) -> Option<Vec<u8>> {
        if len > MAX_TABLE_BYTES || len as u64 > self.left {
            return None;
        }
        let got = self.file.read_at(offset as u64, len).ok()?;
        self.read = self.read.saturating_add(got.len() as u64);
        self.left = self.left.saturating_sub(got.len() as u64);
        Some(got)
    }
}

impl Source for Parts {
    fn get(&mut self, offset: usize, len: usize) -> Option<Cow<'_, [u8]>> {
        if self.head.is_empty() {
            self.head = self.fetch(0, HEAD_BYTES)?;
        }
        let end = offset.checked_add(len)?;
        if end <= self.head.len() {
            return self.head.get(offset..end).map(Cow::Borrowed);
        }
        let got = self.fetch(offset, len)?;
        (got.len() == len).then_some(Cow::Owned(got))
    }
}

/// The faces of a font file: one for `ttf`/`otf`, up to
/// [`MAX_FACES_PER_FILE`] for a collection. Faces without a usable family name
/// are skipped. Never panics.
#[must_use]
pub fn parse_faces(data: &[u8]) -> Vec<(u32, FaceInfo)> {
    let mut data = data;
    faces_of(&mut data)
}

fn faces_of(source: &mut dyn Source) -> Vec<(u32, FaceInfo)> {
    let mut out = Vec::new();
    // The faces of a collection mostly share the table that says what they have.
    let mut seen = Seen::new();
    if source.get(0, 4).as_deref() == Some(b"ttcf") {
        let count = number(source, 8).unwrap_or(0).min(MAX_FACES_PER_FILE);
        for i in 0..count {
            let off = number(source, 12 + (i as usize) * 4).map(|o| o as usize);
            if let Some(info) = off.and_then(|o| parse_face_at(source, o, &mut seen)) {
                out.push((i, info));
            }
        }
    } else if let Some(info) = parse_face_at(source, 0, &mut seen) {
        out.push((0, info));
    }
    out
}

/// The characters of the `cmap`s read so far, by where each is.
type Seen = BTreeMap<(usize, usize), Coverage>;

fn number(source: &mut dyn Source, at: usize) -> Option<u32> {
    u32_at(&source.get(at, 4)?, 0)
}

/// Where the tables of the font are whose directory starts at `base`.
fn directory(source: &mut dyn Source, base: usize) -> Option<Vec<([u8; 4], usize, usize)>> {
    let count = usize::from(u16_at(&source.get(base, 12)?, 4)?);
    let records = source.get(base.checked_add(12)?, count.checked_mul(16)?)?;
    let (records, _) = records.as_chunks::<16>();
    records
        .iter()
        .map(|r| {
            let tag = *r.first_chunk::<4>()?;
            Some((tag, u32_at(r, 8)? as usize, u32_at(r, 12)? as usize))
        })
        .collect()
}

/// What a `cmap` has.
fn coverage(t: &[u8]) -> Option<Coverage> {
    let span = Span {
        offset: 0,
        len: t.len(),
    };
    let map = Cmap::parse(t, span).ok()?;
    Some(Coverage(map.ranges(t, MAX_RANGES).into()))
}

fn parse_face_at(source: &mut dyn Source, base: usize, seen: &mut Seen) -> Option<FaceInfo> {
    // Version: TrueType, `true`, `OTTO`.
    match number(source, base)? {
        0x0001_0000 | 0x7472_7565 | 0x4F54_544F => {}
        _ => return None,
    }
    let tables = directory(source, base)?;
    let find = |tag: &[u8; 4]| {
        let found = tables.iter().find(|(t, _, _)| t == tag);
        found.map(|(_, offset, len)| (*offset, *len))
    };
    let (offset, len) = find(b"name")?;
    let (family1, family16, style) = {
        let name = source.get(offset, len)?;
        let style = name_string(&name, 17).or_else(|| name_string(&name, 2));
        (
            name_string(&name, 1),
            name_string(&name, 16),
            style.unwrap_or_default(),
        )
    };
    let legacy_family = family1.clone().or_else(|| family16.clone())?;
    let family = family16.or(family1)?;

    let os2 = find(b"OS/2").and_then(|(o, l)| source.get(o, l).map(Cow::into_owned));
    let os2 = os2.as_deref();
    let fs_selection = os2.and_then(|t| u16_at(t, 62));
    let mac_style = find(b"head").and_then(|(o, l)| u16_at(&source.get(o, l)?, 44));
    let weight = os2
        .and_then(|t| u16_at(t, 4))
        .filter(|w| (1..=1000).contains(w))
        // Without that table there is one bit to go by.
        .unwrap_or(match mac_style {
            Some(m) if os2.is_none() && m & 1 != 0 => 700,
            _ => 400,
        });
    let italic = match fs_selection {
        Some(fs) => fs & 1 != 0 || fs & (1 << 9) != 0,
        None => mac_style.is_some_and(|m| m & 2 != 0),
    };
    let covers = find(b"cmap").map(|at| {
        if let Some(c) = seen.get(&at) {
            return c.clone();
        }
        let table = source.get(at.0, at.1);
        let c = table.and_then(|t| coverage(&t)).unwrap_or_default();
        seen.insert(at, c.clone());
        c
    });
    Some(FaceInfo {
        family,
        legacy_family,
        style,
        weight,
        italic,
        covers: covers.unwrap_or_default(),
    })
}

/// Name ID `id` from a `name` table: prefer Windows English (3, any, 0x409),
/// then any Windows record, then Unicode platform 0, then Mac Roman (1, 0) only
/// if pure ASCII. Bounds-checked throughout.
fn name_string(name: &[u8], id: u16) -> Option<String> {
    let count = usize::from(u16_at(name, 2)?);
    let storage = usize::from(u16_at(name, 4)?);
    let mut best: Option<(u8, String)> = None;
    for i in 0..count {
        let rec = 6usize.checked_add(i.checked_mul(12)?)?;
        if u16_at(name, rec + 6)? != id {
            continue;
        }
        let platform = u16_at(name, rec)?;
        let language = u16_at(name, rec + 4)?;
        let len = usize::from(u16_at(name, rec + 8)?);
        let off = storage.checked_add(usize::from(u16_at(name, rec + 10)?))?;
        let Some(raw) = name.get(off..off.checked_add(len)?) else {
            continue;
        };
        let (rank, text) = match platform {
            3 => (if language == 0x409 { 4 } else { 3 }, utf16be(raw)),
            0 => (2, utf16be(raw)),
            1 if raw.is_ascii() => (1, Some(String::from_utf8_lossy(raw).into_owned())),
            _ => continue,
        };
        let Some(text) = text.map(|t| clean(&t)).filter(|t| !t.is_empty()) else {
            continue;
        };
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((rank, text));
        }
    }
    best.map(|(_, t)| t)
}

fn utf16be(raw: &[u8]) -> Option<String> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let (pairs, _) = raw.as_chunks::<2>();
    let units = pairs.iter().copied().map(u16::from_be_bytes);
    char::decode_utf16(units)
        .take(MAX_NAME_CHARS * 2)
        .collect::<Result<String, _>>()
        .ok()
}

/// Trim, drop control characters, cap the length.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// An in-memory [`DirReader`] for tests: paths map to directories or files.
#[derive(Clone, Debug, Default)]
pub struct FakeFs {
    entries: BTreeMap<PathBuf, FakeEntry>,
}

#[derive(Clone, Debug)]
enum FakeEntry {
    Dir,
    File(Vec<u8>),
    Symlink,
}

impl FakeFs {
    pub fn new() -> FakeFs {
        FakeFs::default()
    }

    /// Add a file, creating its parent directories.
    pub fn file(&mut self, path: &str, bytes: Vec<u8>) -> &mut FakeFs {
        self.parents(Path::new(path));
        self.entries
            .insert(PathBuf::from(path), FakeEntry::File(bytes));
        self
    }

    /// Add a symlink (never followed by the scan).
    pub fn symlink(&mut self, path: &str) -> &mut FakeFs {
        self.parents(Path::new(path));
        self.entries.insert(PathBuf::from(path), FakeEntry::Symlink);
        self
    }

    pub fn dir(&mut self, path: &str) -> &mut FakeFs {
        self.parents(Path::new(path));
        self.entries.insert(PathBuf::from(path), FakeEntry::Dir);
        self
    }

    fn parents(&mut self, p: &Path) {
        for a in p.ancestors().skip(1) {
            if a.as_os_str().is_empty() {
                continue;
            }
            self.entries.entry(a.to_owned()).or_insert(FakeEntry::Dir);
        }
    }
}

impl DirReader for FakeFs {
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<String>> {
        match self.entries.get(dir) {
            Some(FakeEntry::Dir) => Ok(self
                .entries
                .keys()
                .filter(|p| p.parent() == Some(dir))
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect()),
            _ => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        match self.entries.get(path) {
            Some(FakeEntry::Dir) => Ok(Meta {
                kind: EntryKind::Dir,
                len: 0,
            }),
            Some(FakeEntry::File(b)) => Ok(Meta {
                kind: EntryKind::File,
                len: b.len() as u64,
            }),
            Some(FakeEntry::Symlink) => Ok(Meta {
                kind: EntryKind::Symlink,
                len: 0,
            }),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn read_bytes(&self, path: &Path, max_len: u64) -> io::Result<Vec<u8>> {
        match self.entries.get(path) {
            Some(FakeEntry::File(b)) if (b.len() as u64) <= max_len => Ok(b.clone()),
            Some(FakeEntry::File(_)) => Err(io::Error::from(io::ErrorKind::InvalidData)),
            _ => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn FontFile>> {
        Ok(Box::new(FakeFile(self.read_bytes(path, u64::MAX)?)))
    }
}

struct FakeFile(Vec<u8>);

impl FontFile for FakeFile {
    fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let rest = self
            .0
            .iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX));
        Ok(rest.take(len).copied().collect())
    }
}

#[cfg(test)]
mod tests;
