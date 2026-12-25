//! One window for what other programs open (ADR 110): the browser started again, by a link in a
//! mail or by hand, passes its addresses to the window that is there and ends.
//!
//! What is passed is addresses and nothing else, as the reader would type them: any program that
//! could connect here could as well start the browser with them. The window looks at them as it
//! looks at what is typed.

use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

use px_sandbox::local::{Listener, Stream, connect};

/// The most that is passed at once, in bytes and in addresses.
const MOST_BYTES: usize = 256 << 10;
const MOST: usize = 50;
/// How long the one that was started waits for the window that is there.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long the window listens to one that says nothing.
const GOES: Duration = Duration::from_secs(2);
/// It is waited for in one piece, and not looked for again and again.
const LONG: Duration = Duration::from_secs(60 * 60);
const TAKEN: &[u8] = b"taken\n";

/// Where the window with the profile in `root` listens: `name`, and which profile it is.
#[must_use]
pub fn place(name: &str, root: &Path) -> String {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    // FNV-1a: only to tell a few of them apart.
    let hash = root
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{name}-{hash:016x}")
}

/// Addresses for the window that listens at `place`. Whether there was one that took them.
#[must_use]
pub fn pass_on(place: &str, addresses: &[String]) -> bool {
    let Ok(mut stream) = connect(place) else {
        return false;
    };
    let mut all: String = addresses
        .iter()
        .filter(|a| !a.contains(['\n', '\r']))
        .map(|a| format!("{a}\n"))
        .collect();
    all.push('\n');
    let (tell, hear) = channel();
    let Ok(end) = stream.another() else {
        return false;
    };
    let talk = move || {
        let mut said = [0u8; TAKEN.len()];
        let done = stream
            .write_all(all.as_bytes())
            .and_then(|()| stream.read_exact(&mut said));
        let _ = tell.send(done.is_ok() && said == *TAKEN);
    };
    let begun = Builder::new().name("links".into()).spawn(talk).is_ok();
    let taken = begun && hear.recv_timeout(PATIENCE).unwrap_or(false);
    end.hang_up();
    taken
}

/// What listens for them. It is gone with this.
pub struct Links {
    place: String,
    came: Receiver<Vec<String>>,
    over: Arc<AtomicBool>,
    door: Option<JoinHandle<()>>,
}

impl Links {
    /// Listen at `place`, and call `wake` when something has come.
    ///
    /// Fails when another window does ([`io::ErrorKind::AddrInUse`]).
    pub fn open(place: &str, wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Links> {
        let mut listener = Listener::open(place)?;
        let (tell, came) = channel();
        let over = Arc::new(AtomicBool::new(false));
        let until = Arc::clone(&over);
        let listen = move || {
            while !until.load(Ordering::Acquire) {
                match listener.accept(LONG) {
                    Ok(Some(stream)) if !until.load(Ordering::Acquire) => {
                        hear(stream, &tell, &wake);
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        };
        let door = Builder::new().name("links".into()).spawn(listen)?;
        Ok(Links {
            place: place.to_owned(),
            came,
            over,
            door: Some(door),
        })
    }

    /// The next addresses that were passed on. There may be none in it: somebody started the
    /// browser again.
    #[must_use]
    pub fn came(&self) -> Option<Vec<String>> {
        self.came.try_recv().ok()
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Release);
        // It waits for somebody to connect.
        let Ok(end) = connect(&self.place) else {
            return;
        };
        if let Some(door) = self.door.take() {
            let _ = door.join();
        }
        end.hang_up();
    }
}

/// Hear one out, in a thread of its own so that nobody can keep the next waiting for long.
fn hear(mut stream: Stream, tell: &Sender<Vec<String>>, wake: &Arc<dyn Fn() + Send + Sync>) {
    let Ok(end) = stream.another() else { return };
    let (tell, wake) = (tell.clone(), Arc::clone(wake));
    let (done, over) = channel::<()>();
    let listen = move || {
        let _done = done;
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        let whole = |all: &[u8]| all == b"\n" || all.ends_with(b"\n\n");
        while !whole(&all) {
            match stream.read(&mut buf) {
                Ok(n) if n > 0 => all.extend_from_slice(buf.get(..n).unwrap_or_default()),
                _ => return,
            }
            if all.len() > MOST_BYTES {
                return;
            }
        }
        let Ok(all) = String::from_utf8(all) else {
            return;
        };
        let addresses = all.lines().filter(|l| !l.is_empty()).take(MOST);
        if tell.send(addresses.map(str::to_owned).collect()).is_ok() {
            wake();
            let _ = stream.write_all(TAKEN);
        }
    };
    if Builder::new().name("links".into()).spawn(listen).is_ok() {
        let _ = over.recv_timeout(GOES);
    }
    end.hang_up();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn here(name: &str) -> String {
        format!("{name}-{}", std::process::id())
    }

    fn wait(links: &Links) -> Vec<String> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(came) = links.came() {
                return came;
            }
            assert!(Instant::now() < until, "nothing came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn what_is_passed_on_arrives_and_the_window_is_woken() {
        let place = here("links-a");
        let address = vec!["https://a.example/?b#c".to_owned(), "/tmp/ä.html".into()];
        assert!(!pass_on(&place, &address), "nobody is there");
        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        let wake = move || {
            count.fetch_add(1, Ordering::Relaxed);
        };
        let links = Links::open(&place, Arc::new(wake)).expect("open");
        assert!(Links::open(&place, Arc::new(|| {})).is_err());
        assert!(pass_on(&place, &address));
        assert_eq!(wait(&links), address);
        assert!(pass_on(&place, &[]));
        assert!(wait(&links).is_empty());
        assert_eq!(woken.load(Ordering::Relaxed), 2);
        let begun = Instant::now();
        drop(links);
        assert!(begun.elapsed() < Duration::from_secs(1));
        assert!(!pass_on(&place, &address));
        Links::open(&place, Arc::new(|| {})).expect("again");
    }

    #[test]
    fn one_that_says_nothing_does_not_keep_the_next_waiting() {
        let place = here("links-b");
        let links = Links::open(&place, Arc::new(|| {})).expect("open");
        let _quiet = connect(&place).expect("connect");
        let mut long = connect(&place).expect("connect");
        std::thread::spawn(move || {
            let all = vec![b'x'; 2 * MOST_BYTES];
            let _ = long.write_all(&all);
        });
        // It is given up after a while; whoever waits less has a window of its own.
        std::thread::sleep(GOES + Duration::from_millis(300));
        assert!(pass_on(&place, &["https://b.example/".into()]));
        assert_eq!(wait(&links), ["https://b.example/"]);
    }

    #[test]
    fn each_profile_has_a_place_of_its_own() {
        let a = place("links", Path::new("/home/a"));
        assert_ne!(a, place("links", Path::new("/home/b")));
        assert!(a.len() < 64 && a.starts_with("links-"));
    }
}
