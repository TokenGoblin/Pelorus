#![forbid(unsafe_code)]

//! The process that reads what other programs say (ADR 078).
//!
//! It has their [`Talk`]s and nothing else: no socket, no file, no other process. What it
//! is given came from a program or a page; what it hands back goes to that program or is
//! a question to the window. Its stdin and stdout were given to it when it was made and
//! are the whole of its authority.

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, stdin, stdout};
use std::process::ExitCode;

use px_ipc::mcp::{FromMcp, GuestId, MAX_PIECE_BYTES, Piece, ToMcp};
use px_ipc::script::BoundedStr;
use px_ipc::{Channel, IpcError};
use px_mcp::talk::{Out, Talk};

fn main() -> ExitCode {
    // As in `px-net`: this takes away its own ability to open, connect, execute or
    // enumerate before it reads anything, and the window asks the kernel whether it did.
    #[cfg(target_os = "linux")]
    if let Err(error) = px_sandbox::enter_content_profile() {
        eprintln!("px-mcp: {error}");
        return ExitCode::FAILURE;
    }
    match serve() {
        // The window is gone, or the reader has turned it off.
        Err(IpcError::PeerClosed) | Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("px-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> Result<(), IpcError> {
    let mut channel = Channel::new(BufReader::new(stdin()), BufWriter::new(stdout()));
    channel.send(&FromMcp::Up)?;
    let mut guests: HashMap<GuestId, Talk> = HashMap::new();
    loop {
        match channel.recv::<ToMcp>()? {
            ToMcp::Comes { guest } => {
                if guests.insert(guest, Talk::new()).is_some() {
                    return Err(IpcError::Malformed);
                }
            }
            ToMcp::Left { guest } => {
                guests.remove(&guest);
            }
            ToMcp::Came { guest, bytes } => {
                let Some(talk) = guests.get_mut(&guest) else {
                    // One it has hung up on, and the window has not heard yet.
                    continue;
                };
                let all = talk.hear(bytes.as_slice());
                if all.contains(&Out::HangUp) {
                    guests.remove(&guest);
                }
                for out in all {
                    let message = match out {
                        Out::Says(text) => {
                            say(&mut channel, guest, &text)?;
                            continue;
                        }
                        Out::Called(name) => FromMcp::Called {
                            guest,
                            name: BoundedStr::truncated(name),
                        },
                        Out::Asks(act, what) => FromMcp::Asks { guest, act, what },
                        Out::Forget(act) => FromMcp::Forget { guest, act },
                        Out::HangUp => FromMcp::HangUp { guest },
                    };
                    channel.send(&message)?;
                }
            }
            ToMcp::Did {
                guest,
                act,
                outcome,
            } => {
                let talk = guests.get_mut(&guest);
                if let Some(text) = talk.and_then(|t| t.did(act, outcome)) {
                    say(&mut channel, guest, &text)?;
                }
            }
        }
    }
}

/// Hand something over in pieces.
fn say<R: std::io::Read, W: std::io::Write>(
    channel: &mut Channel<R, W>,
    guest: GuestId,
    text: &str,
) -> Result<(), IpcError> {
    for piece in text.as_bytes().chunks(MAX_PIECE_BYTES) {
        let bytes = Piece::new(piece.to_vec()).map_err(|_| IpcError::Malformed)?;
        channel.send(&FromMcp::Says { guest, bytes })?;
    }
    Ok(())
}
