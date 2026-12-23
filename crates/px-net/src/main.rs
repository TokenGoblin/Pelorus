#![forbid(unsafe_code)]

//! The process that reads what servers write (ADR 064).
//!
//! It has the connections' [`Talk`]s and nothing else: no socket, no file, no other
//! process. What it is given came from a server; what it hands back goes to that server or
//! to the window, which decides what becomes of it. Its stdin and stdout were given to it
//! when it was made and are the whole of its authority.
//!
//! One thread does all of it. The largest thing it is told is a piece of a message, so no
//! server keeps the others waiting for longer than that takes to read.

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, stdin, stdout};
use std::process::ExitCode;

use px_ipc::net::{FromNet, LineId, Piece, ToNet};
use px_ipc::{Channel, IpcError};
use px_net::apart;
use px_net::talk::{Line, Out, Talk, Tell};
use px_net::transport::Cancel;
use rustls::ClientConfig;
use std::sync::Arc;

/// Longest request: a form or an upload, and its headers.
const MAX_REQUEST: usize = 64 << 20;

fn main() -> ExitCode {
    // Before the channel is read and before there is a thread, this takes away its own
    // ability to open, connect, execute or enumerate. The window does not trust that it
    // happened: it asks the kernel. Windows has no second stage yet (ADR 048), and there
    // the process keeps the profile it was made with.
    #[cfg(target_os = "linux")]
    if let Err(error) = px_sandbox::enter_content_profile() {
        eprintln!("px-net: {error}");
        return ExitCode::FAILURE;
    }
    match serve() {
        // The window is gone.
        Err(IpcError::PeerClosed) | Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("px-net: {error}");
            ExitCode::FAILURE
        }
    }
}

struct Conversation {
    talk: Talk,
    /// The pieces of a request that has not all come.
    request: Vec<u8>,
}

fn serve() -> Result<(), IpcError> {
    let mut channel = Channel::new(BufReader::new(stdin()), BufWriter::new(stdout()));
    channel.send(&FromNet::Up)?;
    let mut roots = apart::Roots::default();
    let mut config: Option<Arc<ClientConfig>> = None;
    let mut lines: HashMap<LineId, Conversation> = HashMap::new();
    loop {
        let message = channel.recv::<ToNet>()?;
        let line = message.line();
        let config = match (&message, &config) {
            (
                ToNet::Roots {
                    ders,
                    built_in,
                    last,
                },
                None,
            ) => {
                roots.add(ders.as_slice().iter().map(|d| d.as_slice()), *built_in);
                if *last {
                    config = Some(std::mem::take(&mut roots).config());
                }
                continue;
            }
            (ToNet::Roots { .. }, Some(_)) | (_, None) => return Err(IpcError::Malformed),
            (_, Some(c)) => c,
        };
        let Some(line) = line else {
            return Err(IpcError::Malformed);
        };
        if let ToNet::Close { .. } = message {
            lines.remove(&line);
            continue;
        }
        if let ToNet::Open { name, .. } = &message {
            let name = name.as_ref().map(|n| (n.as_str(), Arc::clone(config)));
            let talk = match Talk::new(name) {
                Ok(talk) => talk,
                Err(e) => {
                    channel.send(&apart::failed(line, &e, false))?;
                    continue;
                }
            };
            let request = Vec::new();
            lines.insert(line, Conversation { talk, request });
        }
        let Some(c) = lines.get_mut(&line) else {
            // One that failed, and the window has not heard yet.
            continue;
        };
        let mut whole = Vec::new();
        let tell = match &message {
            ToNet::Open { .. } => Tell::Begin,
            ToNet::Ask {
                request,
                last,
                bodiless,
                ..
            } => {
                if c.request.len() + request.as_slice().len() > MAX_REQUEST {
                    return Err(IpcError::Malformed);
                }
                c.request.extend_from_slice(request.as_slice());
                if !last {
                    continue;
                }
                std::mem::swap(&mut whole, &mut c.request);
                Tell::Ask {
                    request: &whole,
                    bodiless: *bodiless,
                }
            }
            ToNet::Came { bytes, .. } => Tell::Came(bytes.as_slice()),
            ToNet::Ended { .. } => Tell::Ended,
            ToNet::Body { decode, .. } => Tell::Body { decode: *decode },
            ToNet::Roots { .. } | ToNet::Close { .. } => return Err(IpcError::Malformed),
        };
        let mut lost = Ok(());
        let mut out = |out| {
            if lost.is_ok() {
                lost = say(&mut channel, line, out);
            }
            Ok(())
        };
        let turn = c.talk.tell(tell, &Cancel::default(), &mut out);
        lost?;
        let answered = c.talk.answered();
        match turn {
            Ok(turn) => channel.send(&apart::turn(line, turn, answered))?,
            Err(e) => {
                lines.remove(&line);
                channel.send(&apart::failed(line, &e, answered))?;
            }
        }
    }
}

/// Hand something over in pieces.
fn say<R: std::io::Read, W: std::io::Write>(
    channel: &mut Channel<R, W>,
    line: LineId,
    out: Out,
) -> Result<(), IpcError> {
    let (bytes, is_body) = match out {
        Out::Send(b) => (b, false),
        Out::Body(b) => (b, true),
    };
    for piece in bytes.chunks(px_ipc::net::MAX_PIECE_BYTES) {
        let bytes = Piece::new(piece.to_vec()).map_err(|_| IpcError::Malformed)?;
        channel.send(&if is_body {
            FromNet::Body { line, bytes }
        } else {
            FromNet::Send { line, bytes }
        })?;
    }
    Ok(())
}
