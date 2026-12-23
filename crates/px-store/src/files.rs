//! Files of the reader's that a page may have when the reader picks them (ADR 077).
//!
//! What is here only looks. A folder is listed for the reader to pick from, and a file is
//! read when it was picked; which page gets it, and that a page gets nothing else, is for
//! the window to see to.

use std::ffi::OsString;
use std::fmt::Write;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::downloads::default_folder;

/// The most of a folder that is listed.
const MOST: usize = 5000;

/// Something in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its name on the disk, which need not be text.
    pub os_name: OsString,
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
}

/// A file as it was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Whole {
    pub name: String,
    pub modified_ms: i64,
    pub bytes: Vec<u8>,
}

/// Where to begin looking: the reader's pictures for a page that asks for those, and
/// otherwise where downloads go. The nearest folder around it that there is.
#[must_use]
pub fn begin(pictures: bool) -> Option<PathBuf> {
    let downloads = default_folder()?;
    let home = downloads.parent().map(Path::to_path_buf);
    let named = home
        .filter(|_| pictures)
        .map(|h| h.join("Pictures"))
        .filter(|p| p.is_dir());
    let start = named.unwrap_or(downloads);
    start
        .ancestors()
        .find(|p| p.is_dir())
        .map(Path::to_path_buf)
}

/// The folder around one. On Windows there is one more around the drives, which has no name.
#[must_use]
pub fn above(folder: &Path) -> Option<PathBuf> {
    match folder.parent() {
        Some(p) => Some(p.to_path_buf()),
        None if cfg!(windows) && !folder.as_os_str().is_empty() => Some(PathBuf::new()),
        None => None,
    }
}

/// The drives of a computer that has those.
fn drives() -> Vec<Found> {
    let all = ('A'..='Z').map(|c| format!("{c}:\\"));
    all.filter(|d| Path::new(d).is_dir())
        .map(|d| Found {
            name: d.trim_end_matches('\\').to_string(),
            os_name: OsString::from(d),
            is_folder: true,
            size: 0,
        })
        .collect()
}

/// What is in a folder: folders first, each by name. What is hidden is left out.
///
/// # Errors
///
/// When it cannot be read. A single thing in it that cannot be is left out.
pub fn list(folder: &Path) -> io::Result<Vec<Found>> {
    if cfg!(windows) && folder.as_os_str().is_empty() {
        return Ok(drives());
    }
    let mut all: Vec<Found> = fs::read_dir(folder)?
        .take(MOST)
        .filter_map(|e| {
            let e = e.ok()?;
            let os_name = e.file_name();
            let name = os_name.to_string_lossy().into_owned();
            // A link stands for what it leads to.
            let about = fs::metadata(e.path()).ok()?;
            let seen = !name.starts_with('.') && !is_hidden(&about);
            (seen && (about.is_dir() || about.is_file())).then(|| Found {
                os_name,
                name,
                is_folder: about.is_dir(),
                size: about.len(),
            })
        })
        .collect();
    all.sort_by_cached_key(|f| (!f.is_folder, in_order(&f.name), f.name.clone()));
    Ok(all)
}

/// What a name is sorted by: the numbers in it count as numbers, so 9 comes before 10.
fn in_order(name: &str) -> String {
    let mut out = String::new();
    let mut digits = String::new();
    for c in name.to_lowercase().chars().chain(['\0']) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            let _ = write!(out, "{:0>20}", digits.trim_start_matches('0'));
            digits.clear();
        }
        out.push(c);
    }
    out
}

#[cfg(windows)]
fn is_hidden(about: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_HIDDEN and FILE_ATTRIBUTE_SYSTEM.
    about.file_attributes() & 0x6 != 0
}

#[cfg(not(windows))]
fn is_hidden(_: &fs::Metadata) -> bool {
    false
}

/// Read a file, when it is no larger than `most`.
///
/// # Errors
///
/// When it cannot be read, or is larger.
pub fn read(path: &Path, most: u64) -> io::Result<Whole> {
    let file = File::open(path)?;
    let about = file.metadata()?;
    if !about.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::new();
    // It may grow while it is read.
    file.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > most {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let since = |t: SystemTime| match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
    };
    Ok(Whole {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        modified_ms: about.modified().map(since).unwrap_or_default(),
        bytes,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn numbers_in_names_are_in_order() {
        let mut all = [
            "IMG_10.jpg",
            "img_9.jpg",
            "IMG_0010b.jpg",
            "IMG_2 (1).jpg",
            "IMG_2.jpg",
        ];
        all.sort_by_key(|n| in_order(n));
        let expected = [
            "IMG_2 (1).jpg",
            "IMG_2.jpg",
            "img_9.jpg",
            "IMG_10.jpg",
            "IMG_0010b.jpg",
        ];
        assert_eq!(all, expected);
    }

    #[test]
    fn a_folder_is_listed_and_a_file_is_read() {
        let folder = std::env::temp_dir().join(format!("px-files-{}", std::process::id()));
        fs::create_dir_all(folder.join("beach")).expect("a folder");
        for (name, what) in [("b.jpg", "bb"), ("A.png", "a"), (".hidden", "no")] {
            fs::write(folder.join(name), what).expect("a file");
        }
        let all = list(&folder).expect("it can be read");
        let seen: Vec<_> = all.iter().map(|f| (f.name.as_str(), f.is_folder)).collect();
        assert_eq!(seen, [("beach", true), ("A.png", false), ("b.jpg", false)]);
        assert_eq!(all.last().map(|f| f.size), Some(2));
        let one = read(&folder.join("b.jpg"), 2).expect("it is small enough");
        assert_eq!(
            (one.name.as_str(), one.bytes.as_slice()),
            ("b.jpg", &b"bb"[..])
        );
        assert!(one.modified_ms > 1_600_000_000_000);
        assert!(read(&folder.join("b.jpg"), 1).is_err(), "it is too large");
        assert!(read(&folder.join("beach"), 9).is_err(), "it is no file");
        assert!(list(&folder.join("nowhere")).is_err());
        fs::remove_dir_all(&folder).expect("it goes");
    }
}
