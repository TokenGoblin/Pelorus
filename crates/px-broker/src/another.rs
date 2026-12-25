//! This program started once more, for a window that keeps nothing (ADR 112). It shares nothing
//! with the one that starts it but the file that it is run from.

use std::io;
use std::process::{Command, Stdio};

/// Start this program with `args`, and leave it to itself.
///
/// # Errors
/// When it cannot be found or started.
pub fn start(args: &[&str]) -> io::Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .args(args)
        .stdin(Stdio::null())
        .spawn()?;
    // On Linux one that has ended stays until somebody asks how. If nobody can, it stays
    // until this window closes.
    let _ = std::thread::Builder::new().spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Of a test that is the test program, which can be asked for something harmless.
    #[test]
    fn this_program_is_started() {
        super::start(&["--list"]).unwrap();
    }
}
