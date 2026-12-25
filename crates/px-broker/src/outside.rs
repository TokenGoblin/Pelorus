//! A saved file handed to the system, which opens it with the program that it has for such
//! files, or shows it in its folder (ADR 119). Only the reader's own press leads here.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

/// What the system is to do with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Open,
    /// Show the folder that it is in.
    Folder,
}

/// Hand over the file at `path`, and leave whatever that starts to itself.
///
/// # Errors
/// `NotFound` when the file is not there any more; anything else when the system cannot be
/// asked.
pub fn hand(path: &Path, way: Way) -> io::Result<()> {
    if !path.is_absolute() {
        // A name that begins like an option, or one that is looked for elsewhere.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut child = asked(path, way)
        .ok_or(io::ErrorKind::Unsupported)?
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // As in `another`: it is asked how it ended, so that nothing of it stays.
    let _ = std::thread::Builder::new().spawn(move || child.wait());
    Ok(())
}

/// The part of Windows that shows folders opens files as well, and asks first where a file is
/// marked as from the internet. It is started from the folder of the system and from no other.
#[cfg(windows)]
fn asked(path: &Path, way: Way) -> Option<Command> {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from);
    let mut c = Command::new(root.filter(|r| r.is_absolute())?.join("explorer.exe"));
    match way {
        Way::Open => _ = c.arg(path),
        Way::Folder => {
            // It reads this by its own rules. A name cannot have a quotation mark in it.
            let mut what = std::ffi::OsString::from("/select,\"");
            what.push(path);
            what.push("\"");
            c.raw_arg(what);
        }
    }
    Some(c)
}

/// What every desktop has for this. It cannot mark one file of a folder.
#[cfg(not(windows))]
fn asked(path: &Path, way: Way) -> Option<Command> {
    let mut c = Command::new("xdg-open");
    c.arg(match way {
        Way::Open => path,
        Way::Folder => path.parent()?,
    });
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_file_that_is_there_is_handed_over() {
        let kind = |p: &Path| hand(p, Way::Open).unwrap_err().kind();
        assert_eq!(kind(Path::new("a.pdf")), io::ErrorKind::InvalidInput);
        let dir = std::env::temp_dir();
        assert_eq!(kind(&dir.join("px-not-there.pdf")), io::ErrorKind::NotFound);
        assert_eq!(kind(&dir), io::ErrorKind::NotFound, "a folder is no file");
    }

    #[test]
    fn it_is_named_in_full() {
        let file = std::env::temp_dir().join("a file, and more.pdf");
        let args = |way| -> Vec<String> {
            let c = asked(&file, way).unwrap();
            assert!(cfg!(not(windows)) || Path::new(c.get_program()).is_absolute());
            c.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(args(Way::Open), [file.to_string_lossy()]);
        let shown = args(Way::Folder);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].contains("a file, and more.pdf"), cfg!(windows));
    }
}
