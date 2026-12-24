#![forbid(unsafe_code)]

//! What a program starts to use the browser (ADR 078): it hands what it is told to the
//! window that is open, and what the window says back. It knows nothing of what either
//! means, and is done when one of them is.

use std::io::{Read, Write, stdin, stdout};
use std::process::ExitCode;

use px_sandbox::local::{Stream, connect};

/// Hand over what is there as soon as it is.
fn pass(mut from: impl Read, mut to: impl Write) {
    let mut bytes = vec![0; 64 << 10];
    while let Ok(n @ 1..) = from.read(&mut bytes) {
        let some = bytes.get(..n).unwrap_or_default();
        if to.write_all(some).and_then(|()| to.flush()).is_err() {
            break;
        }
    }
}

fn run(stream: Stream) -> std::io::Result<()> {
    let to = stream.another()?;
    // This one waits for its input as long as that takes, so nobody waits for it.
    std::thread::Builder::new().spawn(move || {
        let hangs = to.another();
        pass(stdin(), to);
        // Nobody asks any more, and what is still answered has nobody to read it.
        if let Ok(s) = hangs {
            s.hang_up();
        }
    })?;
    pass(stream, stdout());
    Ok(())
}

fn main() -> ExitCode {
    match connect(px_brand::DOOR).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("{}", px_brand::ui::DOOR_CLOSED);
            ExitCode::FAILURE
        }
    }
}
