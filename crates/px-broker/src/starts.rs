//! The start of a process that reads for the browser, up to its first word.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::mpsc::channel;
use std::time::Duration;

use px_ipc::{Channel, Message};
use px_sandbox::SandboxedChild;

use crate::page::Lost;

/// How long one may take to say it. It is there in a moment; one that says nothing at all must
/// not keep whoever waits for it.
const START: Duration = Duration::from_secs(30);

/// One that has said that it is there, and that the system says has shut itself in.
pub(crate) struct Up {
    pub(crate) child: SandboxedChild,
    pub(crate) from: BufReader<File>,
    pub(crate) to: File,
}

/// Start `program` and hear its first word, which is to be one that `is_up` knows.
pub(crate) fn start<M: Message + Send + 'static>(
    program: &Path,
    is_up: fn(&M) -> bool,
) -> Result<Up, Lost> {
    if !program.is_file() {
        return Err(Lost::Missing);
    }
    let mut child = px_sandbox::spawn(program).map_err(|_| Lost::Unconfined)?;
    let up = first_word(&mut child, is_up);
    if up.is_err() {
        // That ends the thread that listens as well.
        let _ = child.kill();
        let _ = child.wait();
    }
    let (from, to) = up?;
    Ok(Up { child, from, to })
}

fn first_word<M: Message + Send + 'static>(
    child: &mut SandboxedChild,
    is_up: fn(&M) -> bool,
) -> Result<(BufReader<File>, File), Lost> {
    let (Some(from), Some(to)) = (child.take_stdout(), child.take_stdin()) else {
        return Err(Lost::Ended);
    };
    let (tell, told) = channel();
    let hears = move || {
        let mut said = Channel::new(BufReader::new(from), std::io::sink());
        let word = said.recv::<M>();
        let _ = tell.send((word, said.into_parts().0));
    };
    let hears = std::thread::Builder::new()
        .name("start".into())
        .spawn(hears);
    hears.map_err(|_| Lost::Ended)?;
    let Ok((Ok(word), from)) = told.recv_timeout(START) else {
        return Err(Lost::Ended);
    };
    if !is_up(&word) {
        return Err(Lost::Protocol);
    }
    // The kernel is asked, not the process, before anything goes in.
    match child.verify_stage_two() {
        Ok(_) => Ok((from, to)),
        Err(_) => Err(Lost::Unconfined),
    }
}
