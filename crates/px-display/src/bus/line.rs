//! A line to a bus: getting on it, and messages both ways. Whoever reads waits, on a thread of
//! its own; what is said goes by another, so that nobody else ever waits for the bus.

use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use super::wire::{self, Message};

/// How long the bus may take to let us on.
const PATIENCE: Duration = Duration::from_secs(5);
/// The most messages that wait to go out.
const MOST_WAITING: usize = 4096;

/// What comes in.
pub struct Line {
    stream: UnixStream,
    got: Vec<u8>,
}

/// What goes out.
#[derive(Clone)]
pub struct Say {
    out: SyncSender<Vec<u8>>,
    last: Arc<AtomicU32>,
    stream: Arc<UnixStream>,
}

impl Say {
    /// Say it, once there is room. Its number, by which an answer is known.
    pub fn say(&self, message: Message) -> Option<u32> {
        let (serial, bytes) = self.ready(message)?;
        self.out.send(bytes).ok()?;
        Some(serial)
    }

    /// Say it without ever waiting. A bus that has not taken thousands of messages has stopped,
    /// and we leave it.
    pub fn say_now(&self, message: Message) -> Option<u32> {
        let (serial, bytes) = self.ready(message)?;
        match self.out.try_send(bytes) {
            Ok(()) => Some(serial),
            Err(TrySendError::Full(_)) => {
                self.end();
                None
            }
            Err(TrySendError::Disconnected(_)) => None,
        }
    }

    fn ready(&self, mut message: Message) -> Option<(u32, Vec<u8>)> {
        // Zero is no number.
        let serial = self.last.fetch_add(1, Ordering::Relaxed).max(1);
        message.serial = serial;
        Some((serial, message.bytes()?))
    }

    pub fn end(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Line {
    /// Get on the bus: say who we are, which it asks the system about, and have a name there.
    pub fn open(mut stream: UnixStream) -> Option<(Line, Say, String)> {
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        stream.write_all(b"\0AUTH EXTERNAL\r\n").ok()?;
        // It asks for a name to go by, and is told that the system's word is enough.
        if spoken(&mut stream)?.starts_with(b"DATA") {
            stream.write_all(b"DATA\r\n").ok()?;
        } else {
            return None;
        }
        if !spoken(&mut stream)?.starts_with(b"OK ") {
            return None;
        }
        stream.write_all(b"BEGIN\r\n").ok()?;
        stream.set_write_timeout(None).ok()?;

        let (out, waiting) = sync_channel::<Vec<u8>>(MOST_WAITING);
        let mut into = stream.try_clone().ok()?;
        let say = Say {
            out,
            last: Arc::new(AtomicU32::new(1)),
            stream: Arc::new(stream.try_clone().ok()?),
        };
        let writes = move || {
            for bytes in waiting {
                if into.write_all(&bytes).is_err() {
                    let _ = into.shutdown(Shutdown::Both);
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new().name("bus-out".into());
        thread.spawn(writes).ok()?;
        let mut line = Line {
            stream,
            got: Vec::new(),
        };
        let bus = "org.freedesktop.DBus";
        let hello = say.say(Message::call(bus, "/org/freedesktop/DBus", bus, "Hello"))?;
        let name = loop {
            let m = line.hear()?;
            if m.answers == hello {
                break m.read().str().map(str::to_owned);
            }
        };
        line.stream.set_read_timeout(None).ok()?;
        Some((line, say, name?))
    }

    /// The next message. `None` when the bus is gone, or says what is no message.
    pub fn hear(&mut self) -> Option<Message> {
        loop {
            if let Some(n) = wire::length(&self.got).ok()?
                && let Some(bytes) = self.got.get(..n)
            {
                let message = wire::message(bytes)?;
                self.got.drain(..n);
                return Some(message);
            }
            let mut more = [0u8; 16384];
            match self.stream.read(&mut more) {
                Ok(0) => return None,
                Ok(n) => self.got.extend_from_slice(more.get(..n)?),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
}

/// A line of what is said before there are messages.
fn spoken(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut one = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        // By the letter, so that nothing is taken of what comes after.
        if stream.read(&mut one).ok()? == 0 || line.len() > 4096 {
            return None;
        }
        line.extend(one);
    }
    Some(line)
}
