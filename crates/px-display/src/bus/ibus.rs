//! Input methods on Linux (ADR 102): programs that make of several keys one letter of a script
//! that has more letters than a keyboard has keys. They are asked over the session's bus, by what
//! IBus has for programs in a sandbox, which Fcitx answers as well.
//!
//! While something is typed in that lets it, each key goes to the input method first, which
//! says whether it takes it. The window goes on meanwhile and keeps the keys in order.

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use px_ui::geom::Rect;

use super::line::{Line, Say};
use super::wire::{Kind, Message};

const BUS: &str = "org.freedesktop.DBus";
/// The door for programs like us, and whoever is behind it.
const PORTAL: &str = "org.freedesktop.portal.IBus";
const DAEMON: &str = "org.freedesktop.IBus";
const PORTAL_PATH: &str = "/org/freedesktop/IBus";
const CONTEXT: &str = "org.freedesktop.IBus.InputContext";
/// We show what is composed, in the page, and say where the keyboard is. The rest, like a list to
/// choose from, it shows by itself.
const SHOWS: u32 = 1 | 1 << 3;
/// A key was let go.
pub const LET_GO: u32 = 1 << 30;
/// The most that waits for the window, and the longest text of one.
const MOST: usize = 4096;
const MOST_WORDS: usize = 1 << 16;

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What has come from the input method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Came {
    /// To the key that had this number: whether it took it.
    Answer(u32, bool),
    /// This is typed.
    Words(String),
    /// This is being composed, or nothing any more.
    Composing(Option<String>),
    /// A key that it does not want after all: what it is, where, and what is held.
    Key(u32, u32, u32),
    /// It is gone, and answers nothing that it was asked.
    Gone,
}

/// Where to ask.
#[derive(Clone)]
struct There {
    say: Say,
    path: String,
}

pub struct Method {
    there: Mutex<Option<There>>,
    came: Mutex<Vec<Came>>,
    /// Makes the window look at what has come.
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Something is typed in.
    is_on: AtomicBool,
    caret: Mutex<Rect>,
    session: Mutex<Option<Say>>,
    over: AtomicBool,
}

impl Method {
    #[must_use]
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Arc<Method> {
        Arc::new(Method {
            there: Mutex::default(),
            came: Mutex::default(),
            wake,
            is_on: AtomicBool::new(false),
            caret: Mutex::default(),
            session: Mutex::default(),
            over: AtomicBool::new(false),
        })
    }

    /// Look for one on the session's bus.
    pub fn begin(self: &Arc<Method>, session: UnixStream) {
        let this = Arc::clone(self);
        let thread = std::thread::Builder::new().name("bus-keys".into());
        let _ = thread.spawn(move || attend(&this, session));
    }

    /// The window is going.
    pub fn end(&self) {
        self.over.store(true, Ordering::Release);
        if let Some(say) = lock(&self.session).take() {
            say.end();
        }
    }

    fn call(&self, member: &str, types: &str, all: &[u32]) -> Option<u32> {
        let there = lock(&self.there).clone()?;
        let call = Message::call(PORTAL, &there.path, CONTEXT, member);
        let call = call.with(types, |w| all.iter().for_each(|n| w.u32(*n)));
        there.say.say_now(call)
    }

    /// Ask it what to do with a key, if there is one and something is typed in. The number that
    /// its answer has.
    #[must_use]
    pub fn ask(&self, sym: u32, code: u32, state: u32) -> Option<u32> {
        if !self.is_on.load(Ordering::Acquire) {
            return None;
        }
        self.call("ProcessKeyEvent", "uuu", &[sym, code, state])
    }

    /// Something is typed in that lets it, or nothing any more.
    pub fn is_on(&self, on: bool) {
        if self.is_on.swap(on, Ordering::AcqRel) != on {
            self.call(if on { "FocusIn" } else { "FocusOut" }, "", &[]);
        }
    }

    /// Where on the screen it is typed, which is where it shows what there is to choose from.
    pub fn is_at(&self, caret: Rect) {
        let was = std::mem::replace(&mut *lock(&self.caret), caret);
        if was != caret {
            self.say_where(caret);
        }
    }

    fn say_where(&self, r: Rect) {
        let all = [r.x, r.y, r.w, r.h].map(i32::cast_unsigned);
        self.call("SetCursorLocation", "iiii", &all);
    }

    /// What has come since this was last asked.
    #[must_use]
    pub fn take(&self) -> Vec<Came> {
        std::mem::take(&mut *lock(&self.came))
    }

    fn put(&self, came: Came) {
        {
            let mut all = lock(&self.came);
            if all.len() >= MOST {
                return;
            }
            all.push(came);
        }
        (self.wake)();
    }
}

/// What a message of the input method says to the window.
#[must_use]
pub fn came(m: &Message) -> Option<Came> {
    let mut r = m.read();
    if m.kind == Kind::Return {
        return Some(Came::Answer(m.answers, r.bool()?));
    }
    // A text of IBus: its name, what it may have besides, the words, and how they look.
    let mut words = || {
        if r.signature()? != "(sa{sv}sv)" {
            return None;
        }
        r.group()?;
        r.str()?;
        r.skip("a{sv}")?;
        let words = r.str()?.to_owned();
        r.skip("v")?;
        (words.len() <= MOST_WORDS).then_some(words)
    };
    match m.member.as_str() {
        "CommitText" => Some(Came::Words(words()?)),
        "UpdatePreeditText" | "UpdatePreeditTextWithMode" => {
            let words = words()?;
            let (_caret, is_shown) = (r.u32()?, r.bool()?);
            let shown = Some(words).filter(|w| is_shown && !w.is_empty());
            Some(Came::Composing(shown))
        }
        "HidePreeditText" => Some(Came::Composing(None)),
        "ForwardKeyEvent" => Some(Came::Key(r.u32()?, r.u32()?, r.u32()?)),
        _ => None,
    }
}

fn attend(method: &Arc<Method>, session: UnixStream) {
    let Some((mut line, say, _)) = Line::open(session) else {
        return;
    };
    *lock(&method.session) = Some(say.clone());
    let bus = |member: &str, words: &str| {
        let call = Message::call(BUS, "/org/freedesktop/DBus", BUS, member);
        say.say(call.with("s", |w| w.str(words)))
    };
    for name in [PORTAL, DAEMON] {
        let rule = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{name}'");
        bus("AddMatch", &rule);
    }
    // One that is not running is not started: whoever has it, has it running.
    let runs = [bus("NameHasOwner", PORTAL), bus("NameHasOwner", DAEMON)];
    let make = || {
        let call = Message::call(
            PORTAL,
            PORTAL_PATH,
            "org.freedesktop.IBus.Portal",
            "CreateInputContext",
        );
        say.say(call.with("s", |w| w.str("px")))
    };
    let mut making = None;
    while let Some(m) = line.hear() {
        if method.over.load(Ordering::Acquire) {
            break;
        }
        let answers = Some(m.answers).filter(|n| *n != 0);
        if m.member == "NameOwnerChanged" && m.from == BUS {
            let mut r = m.read();
            let (Some(name), Some(_), Some(new)) = (r.str(), r.str(), r.str()) else {
                continue;
            };
            if name == PORTAL && lock(&method.there).take().is_some() {
                method.put(Came::Gone);
            }
            if !new.is_empty() && lock(&method.there).is_none() && making.is_none() {
                making = make();
            }
        } else if answers.is_some() && runs.contains(&answers) {
            let is = m.read().bool() == Some(true);
            if is && making.is_none() && lock(&method.there).is_none() {
                making = make();
            }
        } else if answers.is_some() && answers == making {
            making = None;
            let Some(path) = m.read().str().filter(|_| m.kind == Kind::Return) else {
                continue;
            };
            bus(
                "AddMatch",
                &format!("type='signal',sender='{PORTAL}',interface='{CONTEXT}',path='{path}'"),
            );
            *lock(&method.there) = Some(There {
                say: say.clone(),
                path: path.to_owned(),
            });
            method.call("SetCapabilities", "u", &[SHOWS]);
            if method.is_on.load(Ordering::Acquire) {
                method.call("FocusIn", "", &[]);
                method.say_where(*lock(&method.caret));
            }
        } else if m.kind == Kind::Error && answers.is_some() {
            // Of a key, which it does not take then.
            method.put(Came::Answer(m.answers, false));
        } else if m.kind == Kind::Return && m.signature != "b" {
            // To what nobody waits for.
        } else if m.kind != Kind::Call
            && let Some(came) = came(&m)
        {
            method.put(came);
        }
    }
    if lock(&method.there).take().is_some() {
        method.put(Came::Gone);
    }
}
