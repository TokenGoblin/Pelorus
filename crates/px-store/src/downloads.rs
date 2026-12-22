//! Files the reader saves (build-spec, "Downloads").
//!
//! A [`Part`] is one that is arriving: `name.part` in the folder, which becomes the file
//! itself with [`Part::keep`] and is deleted if it is dropped before. So what has its
//! real name is whole, and has been said yes to if that had to be asked.
//!
//! Nothing is ever written over: a name that is taken gets a number. On Windows a file
//! carries the mark that it came from the internet (`Zone.Identifier`), which is what
//! makes the system look at a program before it runs it; the mark says that and not from
//! where, because a file's address is nobody's business but the reader's. On Linux a new
//! file cannot be run until its owner says so, and there is no mark that anything looks
//! at.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// How many files of one name a folder can have before the next is refused.
const MAX_SAME: u32 = 9999;

/// The folder the system keeps a user's downloads in. `None` when it does not say where
/// anything of the user's is.
#[must_use]
pub fn default_folder() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        return Some(var("USERPROFILE")?.join("Downloads"));
    }
    let home = var("HOME")?;
    let dirs = var("XDG_CONFIG_HOME")
        .unwrap_or_else(|| home.join(".config"))
        .join("user-dirs.dirs");
    let named = fs::read_to_string(dirs)
        .ok()
        .and_then(|text| folder_in(&text, &home));
    Some(named.unwrap_or_else(|| home.join("Downloads")))
}

/// `XDG_DOWNLOAD_DIR` in a `user-dirs.dirs` file: `"$HOME/x"` or `"/x"`, in quotes, with
/// a backslash before what a shell would read otherwise.
fn folder_in(text: &str, home: &Path) -> Option<PathBuf> {
    let value = text.lines().rev().find_map(|line| {
        let rest = line.trim().strip_prefix("XDG_DOWNLOAD_DIR")?;
        rest.trim_start()
            .strip_prefix('=')?
            .trim()
            .strip_prefix('"')?
            .strip_suffix('"')
    })?;
    let mut plain = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        plain.push(if c == '\\' { chars.next()? } else { c });
    }
    match plain.strip_prefix("$HOME") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            Some(home.join(rest.trim_start_matches('/')))
        }
        Some(_) => None,
        None => Some(PathBuf::from(plain)).filter(|p| p.is_absolute()),
    }
}

/// A file that is arriving.
#[derive(Debug)]
pub struct Part {
    file: Option<File>,
    path: PathBuf,
    folder: PathBuf,
    name: String,
}

/// `name` with a number before its ending, the first time without: `a.txt`, `a (1).txt`.
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    // The ending a system goes by is the last one, and `.tar` before it belongs to it.
    let stem_len = match name.rfind('.') {
        Some(at) if at > 0 => {
            let before = name.get(..at).unwrap_or_default();
            before
                .strip_suffix(".tar")
                .filter(|b| !b.is_empty())
                .map_or(at, str::len)
        }
        _ => name.len(),
    };
    let (stem, ending) = name.split_at(stem_len);
    format!("{stem} ({n}){ending}")
}

/// Make a new file in `folder` called as `name` as can be.
fn make(folder: &Path, name: impl Fn(u32) -> String) -> io::Result<(File, PathBuf)> {
    for n in 0..=MAX_SAME {
        let path = folder.join(name(n));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            // What Windows says of a name that a folder has.
            Err(_) if path.is_dir() => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

impl Part {
    /// Begin a file to be called `name` in `folder`, which is made if it is not there.
    /// `name` is to be one part of a path and nothing more, or this is refused.
    pub fn begin(folder: &Path, name: &str) -> io::Result<Part> {
        let mut parts = Path::new(name).components();
        let plain = matches!(parts.next(), Some(std::path::Component::Normal(_)))
            && parts.next().is_none()
            && !name.contains(['/', '\\', ':', '\0']);
        if !plain {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a file name",
            ));
        }
        fs::create_dir_all(folder)?;
        let (file, path) = make(folder, |n| format!("{}.part", numbered(name, n)))?;
        let part = Part {
            file: Some(file),
            path,
            folder: folder.to_path_buf(),
            name: name.to_string(),
        };
        mark(&part.path)?;
        Ok(part)
    }

    /// The whole file has arrived: give it its name, which is returned with its folder.
    pub fn keep(mut self) -> io::Result<PathBuf> {
        // Windows moves no file that is open.
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        // The name is taken by making a file of that name, which only one can, and the
        // move then replaces a file that is ours.
        let (held, path) = make(&self.folder, |n| numbered(&self.name, n))?;
        drop(held);
        if let Err(e) = fs::rename(&self.path, &path) {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        self.path = PathBuf::new();
        Ok(path)
    }
}

impl Write for Part {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.file {
            Some(f) => f.write(buf),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.file = None;
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Say that the file came from the internet, where the system asks (Windows). A disk that
/// cannot hold the mark, a memory stick's for one, holds the file without it, as it does
/// for every browser.
#[cfg(windows)]
fn mark(path: &Path) -> io::Result<()> {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    match fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(e),
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
fn mark(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_goes_before_the_ending() {
        for (name, second) in [
            ("a.txt", "a (1).txt"),
            ("a.tar.gz", "a (1).tar.gz"),
            ("a", "a (1)"),
            ("a.b.pdf", "a.b (1).pdf"),
            (".tar.gz", ".tar (1).gz"),
        ] {
            assert_eq!(numbered(name, 0), name);
            assert_eq!(numbered(name, 1), second);
        }
    }

    #[test]
    #[cfg(unix)]
    fn the_folder_the_desktop_names() {
        let home = Path::new("/home/a");
        let of = |text: &str| folder_in(text, home);
        assert_eq!(
            of("# x\nXDG_MUSIC_DIR=\"$HOME/m\"\nXDG_DOWNLOAD_DIR=\"$HOME/My \\$aves\"\n"),
            Some(PathBuf::from("/home/a/My $aves"))
        );
        assert_eq!(
            of("XDG_DOWNLOAD_DIR=\"/data/in\""),
            Some(PathBuf::from("/data/in"))
        );
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"$HOME/\""), Some(home.to_path_buf()));
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"in\""), None);
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"$HOMEX/in\""), None);
        assert_eq!(of("#XDG_DOWNLOAD_DIR=\"/data/in\""), None);
    }
}
