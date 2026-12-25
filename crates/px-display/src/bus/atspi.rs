//! What is in the window, for the programs that read it to somebody on Linux or use it for them
//! (ADR 101): AT-SPI, by which they ask over a bus of their own.
//!
//! Nothing is said of the window before the desktop says that there are such programs, and what
//! is in it is not even put together before one of them asks or waits for news.
//!
//! - [`Shared`] is what the window and the bus have in common. The window puts in what there is
//!   now, and takes out what is to be done. It never waits for the bus.
//! - `watch` is a thread that hears from the desktop whether there are such programs.
//! - `attend` is another, while there are: it answers them, by [`answers`].

mod answers;
mod news;
mod text;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use px_ui::geom::Rect;
use px_ui::tell::{Id, Kind, Thing, Told, Use, WINDOW};

use super::discover;
use super::line::{Line, Say};
use super::wire::{self, Message};
use crate::tree::Tree;
use answers::Speaker;

/// The most that waits to be done, and the most that is put into a field.
const MOST_USED: usize = 64;
const MOST_WORDS: usize = 1 << 20;

const BUS: &str = "org.freedesktop.DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// Who knows whether there are such programs, and where their bus is.
const LAUNCHER: &str = "org.a11y.Bus";
const LAUNCHER_PATH: &str = "/org/a11y/bus";
const STATUS: &str = "org.a11y.Status";
/// Who knows which programs there are to be read, and who waits for what.
const REGISTRY: &str = "org.a11y.atspi.Registry";
const REGISTRY_PATH: &str = "/org/a11y/atspi/registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const NOTHING: &str = "/org/a11y/atspi/null";

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the window is on the screen, and whether it is the one that is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stands {
    corner: (i32, i32),
    is_active: bool,
}

pub struct Shared {
    /// What the program is called, which is how the window is first called.
    name: String,
    tree: Mutex<Arc<Tree>>,
    stands: Mutex<Stands>,
    used: Mutex<Vec<(Id, Use)>>,
    /// A program wants to hear what is in the window.
    asked: AtomicBool,
    /// And the window has been told that.
    passed_on: AtomicBool,
    /// The bus of those programs, while there is one, and our name there.
    line: Mutex<Option<(Say, String)>>,
    /// The bus of the session.
    session: Mutex<Option<Say>>,
    /// Makes the window look at what is to be done.
    wake: Box<dyn Fn() + Send + Sync>,
    over: AtomicBool,
}

impl Shared {
    #[must_use]
    pub fn new(name: &str, wake: Box<dyn Fn() + Send + Sync>) -> Arc<Shared> {
        let only = Thing {
            id: WINDOW,
            kind: Kind::Window,
            name: name.into(),
            ..Thing::default()
        };
        let told = Told {
            all: vec![only],
            focus: None,
        };
        Arc::new(Shared {
            name: name.into(),
            tree: Mutex::new(Arc::new(Tree::new(told))),
            stands: Mutex::default(),
            used: Mutex::default(),
            asked: AtomicBool::new(false),
            passed_on: AtomicBool::new(false),
            line: Mutex::default(),
            session: Mutex::default(),
            wake,
            over: AtomicBool::new(false),
        })
    }

    /// Begin to hear from the desktop, whose bus this is.
    pub fn begin(self: &Arc<Shared>, session: std::os::unix::net::UnixStream) {
        let this = Arc::clone(self);
        let thread = std::thread::Builder::new().name("bus-session".into());
        let _ = thread.spawn(move || watch(&this, session));
    }

    /// The window is going.
    pub fn end(&self) {
        self.over.store(true, Ordering::Release);
        if let Some(say) = lock(&self.session).take() {
            say.end();
        }
        if let Some((say, _)) = lock(&self.line).take() {
            say.end();
        }
    }

    fn tree(&self) -> Arc<Tree> {
        Arc::clone(&lock(&self.tree))
    }

    /// Whether what is in the window is wanted, for the first time that this is asked after.
    #[must_use]
    pub fn is_newly_asked(&self) -> bool {
        self.asked.load(Ordering::Acquire) && !self.passed_on.swap(true, Ordering::AcqRel)
    }

    /// Whether anybody wants to hear anything at all.
    #[must_use]
    pub fn is_asked(&self) -> bool {
        self.asked.load(Ordering::Acquire)
    }

    fn ask(&self) {
        if !self.asked.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }

    /// What is to be done.
    #[must_use]
    pub fn take_used(&self) -> Vec<(Id, Use)> {
        std::mem::take(&mut *lock(&self.used))
    }

    /// Have something used, once the window gets to it.
    fn use_it(&self, id: Id, how: Use) -> bool {
        {
            let mut used = lock(&self.used);
            if used.len() >= MOST_USED {
                return false;
            }
            used.push((id, how));
        }
        (self.wake)();
        true
    }

    fn say(&self, all: impl FnOnce(&str) -> Vec<Message>) {
        if !self.is_asked() {
            return;
        }
        let line = lock(&self.line).clone();
        let Some((say, me)) = line else { return };
        for message in all(&me) {
            say.say_now(message);
        }
    }

    /// This is what there is now.
    pub fn tell(&self, told: Told) {
        let now = Arc::new(Tree::new(told));
        let old = std::mem::replace(&mut *lock(&self.tree), Arc::clone(&now));
        self.say(|me| news::between(&old, &now, me));
    }

    /// The window is here on the screen.
    pub fn is_at(&self, corner: (i32, i32)) {
        lock(&self.stands).corner = corner;
    }

    /// The window is the one that is used now, or is not any more.
    pub fn is_active(&self, is: bool) {
        let was = std::mem::replace(&mut lock(&self.stands).is_active, is);
        if was != is {
            self.say(|_| news::active(is));
        }
    }
}

/// Hear from the desktop whether there are programs that read windows, until the window goes.
fn watch(shared: &Arc<Shared>, session: std::os::unix::net::UnixStream) {
    let Some((mut line, say, _)) = Line::open(session) else {
        return;
    };
    *lock(&shared.session) = Some(say.clone());
    let sender = format!("sender='{LAUNCHER}'");
    let changes = format!("type='signal',{sender},interface='{PROPERTIES}',path='{LAUNCHER_PATH}'");
    let comes = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{LAUNCHER}'");
    for rule in [changes, comes] {
        say.say(match_rule(&rule));
    }
    // Asked for one after the other. Nobody is started to answer: with no such program running
    // there is nothing to know.
    let get = |property: &str| {
        let call = Message::call(LAUNCHER, LAUNCHER_PATH, PROPERTIES, "Get");
        let mut call = call.with("ss", |w| {
            w.str(STATUS);
            w.str(property);
        });
        call.flags = wire::NO_START;
        say.say(call)
    };
    let mut of = [get("IsEnabled"), get("ScreenReaderEnabled")];
    let mut is = [false; 2];
    let mut address = None;
    while let Some(m) = line.hear() {
        if shared.over.load(Ordering::Acquire) {
            break;
        }
        if m.kind == wire::Kind::Signal {
            // Another than before, or gone: it says how things are now.
            if m.from != BUS || m.member == "NameOwnerChanged" {
                of = [get("IsEnabled"), get("ScreenReaderEnabled")];
            }
            continue;
        }
        if m.answers != 0 && Some(m.answers) == address {
            address = None;
            let there = m.read().str().and_then(discover::open);
            if let Some(stream) = there
                && lock(&shared.line).is_none()
            {
                let this = Arc::clone(shared);
                let thread = std::thread::Builder::new().name("bus-window".into());
                let _ = thread.spawn(move || attend(&this, stream));
            }
            continue;
        }
        for (one, is) in of.iter().zip(&mut is) {
            if m.answers != 0 && *one == Some(m.answers) {
                let mut r = m.read();
                *is = r.signature() == Some("b") && r.bool() == Some(true);
            }
        }
        let [_, reads] = is;
        if reads {
            shared.ask();
        }
        let is_on = is != [false; 2];
        let on = lock(&shared.line).clone();
        match on {
            None if is_on && address.is_none() => {
                let call = Message::call(LAUNCHER, LAUNCHER_PATH, LAUNCHER, "GetAddress");
                address = say.say(call);
            }
            Some((say, _)) if !is_on => say.end(),
            _ => {}
        }
    }
}

fn match_rule(rule: &str) -> Message {
    let call = Message::call(BUS, "/org/freedesktop/DBus", BUS, "AddMatch");
    call.with("s", |w| w.str(rule))
}

/// Answer the programs that read windows, for as long as their bus is there.
fn attend(shared: &Arc<Shared>, stream: std::os::unix::net::UnixStream) {
    let Some((mut line, say, me)) = Line::open(stream) else {
        return;
    };
    {
        let mut there = lock(&shared.line);
        if there.is_some() || shared.over.load(Ordering::Acquire) {
            return say.end();
        }
        *there = Some((say.clone(), me.clone()));
    }
    say.say(match_rule(&format!(
        "type='signal',sender='{REGISTRY}',interface='{REGISTRY}',member='EventListenerRegistered'"
    )));
    let waits = Message::call(REGISTRY, REGISTRY_PATH, REGISTRY, "GetRegisteredEvents");
    let waits = say.say(waits);
    let here = Message::call(REGISTRY, ROOT, "org.a11y.atspi.Socket", "Embed");
    let here = say.say(here.with("(so)", |w| answers::put_object(w, &me, ROOT)));
    let mut speaker = Speaker::new(Arc::clone(shared), me);
    while let Some(m) = line.hear() {
        match m.kind {
            wire::Kind::Call => {
                let answer = speaker.answer(&m);
                if m.flags & wire::NO_REPLY == 0 {
                    say.say(answer);
                }
            }
            // Somebody waits for what the window may have to say.
            wire::Kind::Signal if m.member == "EventListenerRegistered" => shared.ask(),
            wire::Kind::Signal => {}
            _ if Some(m.answers) == waits => {
                let mut r = m.read();
                let one = |r: &mut wire::Reader<'_>| r.skip("(ss)");
                if r.each(8, one).is_some_and(|all| !all.is_empty()) {
                    shared.ask();
                }
            }
            _ if Some(m.answers) == here && m.kind == wire::Kind::Return => {
                let mut r = m.read();
                if let Some(desktop) = answers::object(&mut r) {
                    speaker.desktop = desktop;
                }
            }
            _ => {}
        }
    }
    say.end();
    *lock(&shared.line) = None;
}

/// What is answered to a message, which is what somebody has sent, when this is in the window.
/// `None` when it is no call.
#[cfg(feature = "testing")]
#[must_use]
pub fn answer_to(bytes: &[u8], told: Told) -> Option<Message> {
    let call = wire::message(bytes).filter(|m| m.kind == wire::Kind::Call)?;
    let shared = Shared::new("Some", Box::new(|| {}));
    shared.tell(told);
    Some(Speaker::new(shared, ":1.1".into()).answer(&call))
}

/// Where something is on the screen.
fn on_screen(place: Rect, stands: Stands) -> Rect {
    let (x, y) = stands.corner;
    Rect::new(
        place.x.saturating_add(x),
        place.y.saturating_add(y),
        place.w,
        place.h,
    )
}
