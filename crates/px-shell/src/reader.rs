//! What servers write is read in a process of its own ([`px_broker::net`], ADR 064).
//!
//! This is what a connection of [`px_net::transport`] speaks to: it has the socket, and
//! what comes out of that goes to the process and nowhere else. The window makes sense of
//! an answer only once TLS, HTTP and the codings have been taken off it there.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use px_broker::net::{NetLine, NetProcess, program};
use px_broker::page::Lost;
use px_ipc::gpu::Bounded;
use px_ipc::net::{FromNet, MAX_PIECE_BYTES, MAX_ROOTS, Piece, ToNet};
use px_ipc::page::Raw;
use px_ipc::script::BoundedStr;
use px_net::apart;
use px_net::fetch::FetchError;
use px_net::talk::{Line, Out, Take, Tell, Turn, Wire};
use px_net::transport::Cancel;

/// How often one that waits looks at whether it is still to.
const LOOK_UP: Duration = Duration::from_millis(100);
/// How long the process may take to say something. It has everything it needs.
const PATIENCE: Duration = Duration::from_secs(30);

/// See the module documentation.
pub struct Reader(NetProcess);

impl Reader {
    /// The program that was shipped with this one.
    #[must_use]
    pub fn new() -> Reader {
        Reader::of(program().unwrap_or_default())
    }

    /// `program`, for tests that know where it is.
    #[must_use]
    pub fn of(program: PathBuf) -> Reader {
        Reader(NetProcess::new(program, Box::new(roots)))
    }

    /// Have the process run before anything needs it.
    pub fn start(&self) {
        // What goes wrong is said by the first who needs it.
        let _ = self.0.start();
    }

    /// The number of the process, for tests.
    #[must_use]
    pub fn process_id(&self) -> Option<u32> {
        self.0.process_id()
    }
}

impl From<NetProcess> for Reader {
    fn from(p: NetProcess) -> Reader {
        Reader(p)
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

/// What this computer trusts, in messages.
fn roots() -> Vec<ToNet> {
    let trusted = apart::trusted();
    let ders = trusted.ders.into_iter();
    // One that is longer than any certificate is none.
    let mut ders: Vec<_> = ders.filter_map(|d| Raw::new(d).ok()).collect();
    let mut all = Vec::new();
    loop {
        let rest = ders.split_off(ders.len().min(MAX_ROOTS));
        let last = rest.is_empty();
        all.push(ToNet::Roots {
            ders: Bounded::truncated(std::mem::replace(&mut ders, rest)),
            built_in: trusted.built_in && last,
            last,
        });
        if last {
            return all;
        }
    }
}

impl Wire for Reader {
    fn open(&self, name: Option<&str>) -> Result<Box<dyn Line>, FetchError> {
        let name = match name.map(|n| BoundedStr::new(n.to_string())).transpose() {
            Ok(name) => name,
            Err(_) => return Err(FetchError::Tls("the name is too long".to_string())),
        };
        let line = self.0.line().map_err(|e| lost(&e))?;
        Ok(Box::new(Apart {
            line,
            name,
            answered: false,
        }))
    }
}

fn lost(why: &Lost) -> FetchError {
    FetchError::Reader(match why {
        Lost::Missing => px_brand::ui::NO_READER,
        Lost::Unconfined => px_brand::ui::NO_SANDBOX,
        Lost::Ended | Lost::Protocol => px_brand::ui::READER_LOST,
    })
}

struct Apart {
    line: NetLine,
    name: Option<BoundedStr<{ px_ipc::net::MAX_NAME_BYTES }>>,
    answered: bool,
}

impl Apart {
    fn say(&mut self, what: Tell<'_>) -> Result<(), Lost> {
        let line = self.line.id();
        match what {
            Tell::Begin => self.line.tell(&ToNet::Open {
                line,
                name: self.name.take(),
            }),
            Tell::Ask { request, bodiless } => {
                self.answered = false;
                pieces(request, |request, last| {
                    self.line.tell(&ToNet::Ask {
                        line,
                        request,
                        last,
                        bodiless,
                    })
                })
            }
            // Each is no more than a socket was read for, and has a turn of its own.
            Tell::Came(bytes) => pieces(bytes, |bytes, last| {
                if !last {
                    return Err(Lost::Protocol);
                }
                self.line.tell(&ToNet::Came { line, bytes })
            }),
            Tell::Ended => self.line.tell(&ToNet::Ended { line }),
            Tell::Body { decode } => self.line.tell(&ToNet::Body { line, decode }),
        }
    }

    fn wait(&self, cancel: &Cancel) -> Result<FromNet, FetchError> {
        let since = Instant::now();
        loop {
            match self.line.hear(LOOK_UP) {
                Ok(Some(message)) => return Ok(message),
                Err(why) => return Err(lost(&why)),
                Ok(None) => cancel.check()?,
            }
            if since.elapsed() > PATIENCE {
                self.line.give_up();
            }
        }
    }
}

/// `bytes` in pieces, one at least.
fn pieces(bytes: &[u8], mut each: impl FnMut(Piece, bool) -> Result<(), Lost>) -> Result<(), Lost> {
    let mut rest = bytes;
    loop {
        let (now, after) = rest.split_at(rest.len().min(MAX_PIECE_BYTES));
        let piece = Piece::new(now.to_vec()).map_err(|_| Lost::Protocol)?;
        each(piece, after.is_empty())?;
        if after.is_empty() {
            return Ok(());
        }
        rest = after;
    }
}

impl Line for Apart {
    fn tell(
        &mut self,
        what: Tell<'_>,
        cancel: &Cancel,
        out: &mut Take<'_>,
    ) -> Result<Turn, FetchError> {
        self.say(what).map_err(|e| lost(&e))?;
        loop {
            match self.wait(cancel)? {
                FromNet::Send { bytes, .. } => out(Out::Send(bytes.into_vec()))?,
                FromNet::Body { bytes, .. } => out(Out::Body(bytes.into_vec()))?,
                FromNet::Turn { turn, answered, .. } => {
                    self.answered = answered;
                    let Some(turn) = apart::turn_of(turn) else {
                        self.line.give_up();
                        return Err(lost(&Lost::Protocol));
                    };
                    return Ok(turn);
                }
                FromNet::Failed { why, answered, .. } => {
                    self.answered = answered;
                    return Err(apart::error_of(why));
                }
                FromNet::Up => {
                    self.line.give_up();
                    return Err(lost(&Lost::Protocol));
                }
            }
        }
    }

    fn answered(&self) -> bool {
        self.answered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_trusted_goes_over_whole() {
        let want = apart::trusted().ders.len();
        let all = roots();
        let mut got = 0;
        for (i, m) in all.iter().enumerate() {
            let ToNet::Roots { ders, last, .. } = m else {
                panic!("a certificate");
            };
            assert_eq!(*last, i + 1 == all.len());
            got += ders.as_slice().len();
            assert_eq!(m.line(), None);
        }
        assert_eq!(got, want);
    }

    #[test]
    fn a_long_request_is_cut_and_an_empty_one_is_still_sent() {
        for (len, want) in [
            (0, 1),
            (1, 1),
            (MAX_PIECE_BYTES, 1),
            (MAX_PIECE_BYTES + 1, 2),
        ] {
            let bytes = vec![7; len];
            let (mut got, mut ends) = (Vec::new(), Vec::new());
            pieces(&bytes, |p, last| {
                got.extend_from_slice(p.as_slice());
                ends.push(last);
                Ok(())
            })
            .unwrap();
            assert_eq!(got, bytes);
            assert_eq!(ends.len(), want);
            assert_eq!(ends.iter().filter(|e| **e).count(), 1);
        }
    }
}
