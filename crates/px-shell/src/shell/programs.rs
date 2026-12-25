//! Programs of this computer that use the browser (ADR 078): what they ask for, whether
//! the reader lets them, and doing it.
//!
//! `px_broker::guests` has them connected and `px_broker::grants` remembers what they may
//! do. Here the reader is asked, and what is allowed is done to a tab, as if the reader
//! had done it but for three things: a program cannot save files, reach what is not on the
//! web, or use the clipboard. A tab that a program opens is apart: it has cookies, storage
//! and connections that no other tab has.
//!
//! Everything that a program asks for is noted in a file for the reader, with what came of
//! it.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use px_broker::grants::{Grants, Place, Right, Word};
use px_broker::guests::{Guests, News, program};
use px_ipc::gpu::Bounded;
use px_ipc::mcp::{Act, ActId, After, GuestId, Listed, MAX_TABS, No, Outcome, Piece, Spot, TabNo};
use px_ipc::page::{GuestAsk, Input, Key, LongText, Mods, Pointer, Stroke, ToPage};
use px_ipc::script::BoundedStr;
use px_ui::asking::Question;
use px_ui::settings::SettingRow;
use px_ui::tabs::TabId;
use px_ui::text::sanitize;

use super::frames::Turning;
use super::pages::DocId;
use super::{Shell, Trip};
use crate::nav::{Location, Target};

/// How long after a program last used a tab nobody looks at that is still drawn.
const DRAWN: Duration = Duration::from_secs(20);
/// How long a program waits for a page, and for one to answer.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long nothing has to happen for what a program did to have been done.
const QUIET: Duration = Duration::from_millis(250);
/// The most questions of one program that wait for the reader.
const MOST_ASKED: usize = 8;
/// The most things that are being done for programs.
const MOST_DOING: usize = 32;
/// The most tabs that one program has open.
const MOST_TABS: usize = 12;
/// The most that a page says of itself.
const MOST_SAID: usize = 4 << 20;
/// The most letters of a program's name that are shown.
const NAME: usize = 40;

/// What speaks with the programs. It is something else in tests.
pub trait Door {
    fn news(&self) -> Vec<News>;
    fn did(&self, guest: GuestId, act: ActId, outcome: Outcome);
}

impl Door for Guests {
    fn news(&self) -> Vec<News> {
        Guests::news(self)
    }
    fn did(&self, guest: GuestId, act: ActId, outcome: Outcome) {
        Guests::did(self, guest, act, outcome);
    }
}

/// Something that a program asked for.
struct Asked {
    guest: GuestId,
    act: ActId,
    what: Act,
    /// Where it was asked for.
    place: Option<Place>,
}

/// How far something is that is being done.
enum Stage {
    /// There is no page yet to do it in.
    Before,
    /// The page has been asked, and has said so much.
    Told(DocId, Vec<u8>),
    /// It has been done, and what comes of it is awaited.
    After,
    /// A picture is to be taken.
    Picture,
}

struct Doing {
    asked: Asked,
    tab: TabId,
    stage: Stage,
    since: Instant,
    /// When something last moved.
    moved: Instant,
}

/// While programs may connect.
struct Running {
    door: Box<dyn Door>,
    grants: Grants,
    names: HashMap<GuestId, String>,
    asks: VecDeque<Asked>,
    doing: Vec<Doing>,
}

/// See the module documentation.
#[derive(Default)]
pub(super) struct Programs {
    running: Option<Running>,
    /// Tabs that a program used, and when it last did.
    used: BTreeMap<u64, Instant>,
    /// Those where nobody else has done anything since.
    driven: HashSet<u64>,
}

/// What a page says it was asked for in the log.
fn verb(what: &Act) -> &'static str {
    match what {
        Act::ListTabs => "list the tabs",
        Act::Read(_) => "read",
        Act::Picture(_) => "take a picture of",
        Act::Go(..) => "go elsewhere from",
        Act::Open(_) => "open a tab",
        Act::Press(..) => "press on",
        Act::Type(..) => "type in",
        Act::Scroll(..) => "scroll",
        Act::Run(..) => "run a script in",
    }
}

/// The site of an address, as it is shown and noted.
fn site_of(at: &Target) -> Option<String> {
    let Location::Web(url) = &at.loc else {
        return None;
    };
    super::frames::origin_of(url)
}

/// An address on the web, which is all that a program can ask for.
fn on_the_web(address: &str) -> Option<Target> {
    let at = Target::from_address(address).ok()?;
    site_of(&at).is_some().then_some(at)
}

/// The program that a program starts to connect, which is shipped beside this one.
fn connector() -> Option<PathBuf> {
    let mut at = std::env::current_exe().ok()?;
    at.set_file_name(if cfg!(windows) {
        "px-connect.exe"
    } else {
        "px-connect"
    });
    Some(at)
}

impl Running {
    /// Who asks, as the reader is told.
    fn name(&self, guest: GuestId) -> String {
        match self.names.get(&guest).filter(|n| !n.is_empty()) {
            Some(n) => format!("{} \u{201c}{n}\u{201d}", px_brand::ui::A_PROGRAM),
            None => px_brand::ui::NAMELESS.to_string(),
        }
    }

    fn no(&self, a: &Asked, why: No) {
        self.door.did(a.guest, a.act, Outcome::No(why));
    }

    fn in_pieces(&self, a: &Asked, bytes: &[u8], piece: impl Fn(Piece, bool) -> Outcome) {
        let count = bytes.len().div_ceil(px_ipc::mcp::MAX_PIECE_BYTES).max(1);
        for i in 0..count {
            let from = i * px_ipc::mcp::MAX_PIECE_BYTES;
            let to = (from + px_ipc::mcp::MAX_PIECE_BYTES).min(bytes.len());
            if let Ok(now) = Piece::new(bytes.get(from..to).unwrap_or_default().to_vec()) {
                self.door.did(a.guest, a.act, piece(now, i + 1 == count));
            }
        }
    }
}

impl Programs {
    /// Whether what a program did in this tab is the last that was done in it. Nothing is
    /// saved from it then.
    pub(super) fn is_driven(&self, tab: TabId) -> bool {
        self.driven.contains(&tab.0)
    }

    /// The tabs that are drawn for programs.
    pub(super) fn looks_at(&self) -> impl Iterator<Item = TabId> {
        let recent = |at: &Instant| at.elapsed() < DRAWN;
        self.used
            .iter()
            .filter(move |(_, at)| recent(at))
            .map(|(t, _)| TabId(*t))
    }

    /// The reader has done something in a tab, which is theirs again.
    pub(super) fn reader_acts(&mut self, tab: TabId) {
        self.driven.remove(&tab.0);
    }

    pub(super) fn forget_tab(&mut self, tab: TabId) {
        self.used.remove(&tab.0);
        self.driven.remove(&tab.0);
        if let Some(r) = &mut self.running {
            r.grants.forget_tab(TabNo(tab.0));
        }
    }

    fn use_tab(&mut self, tab: TabId) {
        self.used.insert(tab.0, Instant::now());
    }
}

impl Shell {
    // -- the switch ---------------------------------------------------------------

    /// Let programs connect if the reader has chosen so.
    pub fn begin_programs(&mut self) {
        if self.net.settings().is_ok_and(|s| s.let_programs) {
            let _ = self.open_door();
        }
    }

    fn open_door(&mut self) -> Result<(), &'static str> {
        // In one window at a time.
        if self.shared.door.load(Ordering::Relaxed) {
            return Ok(());
        }
        let at = program().ok_or(px_brand::ui::PROGRAMS_FAILED)?;
        let door = Guests::open(&at, px_brand::DOOR).map_err(|_| px_brand::ui::PROGRAMS_FAILED)?;
        self.let_programs_over(Box::new(door));
        Ok(())
    }

    /// Let those connect that `door` speaks with.
    pub fn let_programs_over(&mut self, door: Box<dyn Door>) {
        self.shared.door.store(true, Ordering::Relaxed);
        self.programs.running = Some(Running {
            door,
            grants: Grants::default(),
            names: HashMap::new(),
            asks: VecDeque::new(),
            doing: Vec::new(),
        });
        self.tell_programs();
    }

    /// Whether programs connect to this window.
    pub(super) fn has_door(&self) -> bool {
        self.programs.running.is_some()
    }

    /// Nobody is connected any more, and nobody can.
    pub(super) fn close_door(&mut self) {
        if self.programs.running.take().is_some() {
            self.shared.door.store(false, Ordering::Relaxed);
        }
        self.programs.used.clear();
        for t in &mut self.tabs {
            t.owner = None;
        }
        self.chrome.set_question(None, &self.font);
        self.tell_programs();
    }

    pub(super) fn let_programs(&mut self, on: bool) -> Result<(), &'static str> {
        if !on {
            // Whatever comes of writing that down.
            self.close_door();
            return self.net.set_let_programs(false);
        }
        self.net.set_let_programs(true)?;
        self.open_door()
    }

    /// The switch for it.
    pub(super) fn programs_row(&self, row: SettingRow) -> SettingRow {
        let there = self.shared.door.load(Ordering::Relaxed);
        let copy = there.then_some(()).and_then(|()| {
            let at = connector()?;
            let words = px_brand::ui::COPY_CONNECTOR.to_string();
            Some((words, at.to_string_lossy().into_owned()))
        });
        let failed = row.on && !there;
        let why = failed.then(|| px_brand::ui::PROGRAMS_FAILED.to_string());
        SettingRow {
            copy,
            trouble: row.trouble.clone().or(why),
            ..row
        }
    }

    /// Have the window show whether programs may connect, and whether one has.
    fn tell_programs(&mut self) {
        let now = self.programs.running.as_ref();
        self.chrome.set_programs(now.map(|r| !r.names.is_empty()));
        self.sync();
    }

    // -- what they ask ------------------------------------------------------------

    /// Hear what programs want, and get on with it. Returns whether there was anything.
    pub(super) fn look_at_programs(&mut self) -> bool {
        let Some(r) = &self.programs.running else {
            return false;
        };
        let news = r.door.news();
        let any = !news.is_empty();
        for n in news {
            self.program_says(n);
        }
        let went_on = self.go_on();
        self.ask_reader();
        any || went_on
    }

    /// How soon there is something to look at.
    pub(super) fn programs_wait(&self) -> Option<Duration> {
        let r = self.programs.running.as_ref()?;
        Some(if !r.doing.is_empty() {
            Duration::from_millis(10)
        } else if r.names.is_empty() {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(50)
        })
    }

    fn program_says(&mut self, news: News) {
        let Some(r) = &mut self.programs.running else {
            return;
        };
        match news {
            News::Came(guest) => {
                r.names.insert(guest, String::new());
                self.tell_programs();
            }
            News::Called(guest, name) => {
                let name = sanitize(&name);
                let short: String = name.trim().chars().take(NAME).collect();
                // It is said between quotation marks, and does not end them.
                let short = short.replace(['\u{201c}', '\u{201d}', '"'], "'");
                r.names.insert(guest, short);
            }
            News::Asks(guest, act, what) => self.asked(guest, act, what),
            News::Forget(guest, act) => {
                r.asks.retain(|a| (a.guest, a.act) != (guest, act));
                r.doing
                    .retain(|d| (d.asked.guest, d.asked.act) != (guest, act));
            }
            News::Left(guest) => {
                r.names.remove(&guest);
                r.asks.retain(|a| a.guest != guest);
                r.doing.retain(|d| d.asked.guest != guest);
                r.grants.forget(guest);
                // What it opened stays for the reader, apart as it was, and is nobody's.
                for t in self.tabs.iter_mut().filter(|t| t.owner == Some(guest)) {
                    t.owner = None;
                }
                self.tell_programs();
            }
            News::Over => self.close_door(),
        }
    }

    /// Where a tab is, for what may be done in it. Nothing of ours and no file is a place.
    fn place_for(&self, guest: GuestId, tab: TabNo) -> Result<Place, No> {
        let t = self.tabs.iter().find(|t| t.id.0 == tab.0);
        let t = t.ok_or(No::NoSuchTab)?;
        let own = t.owner == Some(guest);
        let shown = t.shown_address().and_then(site_of);
        let site = match t.at().and_then(site_of) {
            Some(site) => site,
            // Its own, on the way to its first page.
            None => shown.filter(|_| own).ok_or(No::NotAllowed)?,
        };
        Ok(Place { tab, site, own })
    }

    fn asked(&mut self, guest: GuestId, act: ActId, what: Act) {
        let place = what.about().map(|tab| self.place_for(guest, tab));
        let address = match &what {
            Act::Go(_, a) | Act::Open(a) => on_the_web(a.as_str()).is_some(),
            _ => true,
        };
        let (place, wrong) = match place {
            Some(Err(why)) => (None, Some(why)),
            Some(Ok(p)) => (Some(p), None),
            None => (None, None),
        };
        let wrong = wrong.or((!address).then_some(No::BadAddress));
        let asked = Asked {
            guest,
            act,
            what,
            place,
        };
        let Some(r) = &mut self.programs.running else {
            return;
        };
        let waits = r.asks.iter().filter(|a| a.guest == guest).count();
        let wrong = wrong.or((waits >= MOST_ASKED).then_some(No::TooMany));
        if let Some(why) = wrong {
            r.no(&asked, why);
            self.note(&asked, "refused, because it is not possible");
            return;
        }
        let right = Right::of(&asked.what);
        match r
            .grants
            .word(guest, right, asked.place.as_ref(), Instant::now())
        {
            Word::Yes => self.allow(asked, "done"),
            Word::No => {
                r.no(&asked, No::NotAllowed);
                self.note(&asked, "refused, as you said before");
            }
            Word::Ask => r.asks.push_back(asked),
        }
    }

    /// Show the reader the first question that there is, if it is one still.
    fn ask_reader(&mut self) {
        loop {
            let Some(first) = self.programs.running.as_ref().and_then(|r| r.asks.front()) else {
                if self.chrome.asking().is_open() {
                    self.chrome.set_question(None, &self.font);
                    self.sync();
                }
                return;
            };
            // The tab may be gone or elsewhere, and another answer may be the one to this.
            let now = first
                .what
                .about()
                .map(|tab| self.place_for(first.guest, tab));
            let same = match &now {
                Some(Ok(p)) => first.place.as_ref() == Some(p),
                Some(Err(_)) => false,
                None => true,
            };
            let right = Right::of(&first.what);
            let word = self.programs.running.as_ref().map(|r| {
                let at = Instant::now();
                r.grants.word(first.guest, right, first.place.as_ref(), at)
            });
            if same && word == Some(Word::Ask) {
                let question = self.question(first);
                if self.chrome.asking().question() != Some(&question) {
                    self.chrome.set_question(Some(question), &self.font);
                    self.sync();
                }
                return;
            }
            let again = self.programs.running.as_mut();
            if let Some(a) = again.and_then(|r| r.asks.pop_front()) {
                self.asked(a.guest, a.act, a.what);
            }
        }
    }

    fn question(&self, a: &Asked) -> Question {
        use px_brand::ui;
        let who = self.programs.running.as_ref().map(|r| r.name(a.guest));
        let (ask, about, yes) = match Right::of(&a.what) {
            Right::SeeTabs => (ui::ASKS_FOR_TABS, ui::ASKS_FOR_TABS_ABOUT, ui::ALLOW),
            Right::OwnTabs => (ui::ASKS_TO_OPEN, ui::ASKS_TO_OPEN_ABOUT, ui::ALLOW),
            Right::Read => (ui::ASKS_TO_READ, ui::ASKS_TO_READ_ABOUT, ui::ALLOW),
            Right::Picture => (ui::ASKS_FOR_PICTURE, ui::ASKS_TO_READ_ABOUT, ui::ALLOW),
            Right::Go => (ui::ASKS_TO_GO, ui::ASKS_TO_GO_ABOUT, ui::ALLOW),
            Right::Use => (ui::ASKS_TO_USE, ui::ASKS_TO_USE_ABOUT, ui::ALLOW_A_WHILE),
            Right::Run => (ui::ASKS_TO_RUN, ui::ASKS_TO_RUN_ABOUT, ui::ALLOW_ONCE),
        };
        let mut site = a.place.as_ref().map_or_else(String::new, |p| {
            p.site
                .strip_prefix("https://")
                .unwrap_or(&p.site)
                .to_string()
        });
        let here = self.tabs.get(self.active).map(|t| t.id.0);
        if a.place.as_ref().is_some_and(|p| Some(p.tab.0) != here) {
            site.push_str(ui::IN_ANOTHER_TAB);
        }
        let quote = match &a.what {
            Act::Run(_, code) => code.as_str().to_string(),
            Act::Go(_, to) | Act::Open(to) => to.as_str().to_string(),
            _ => String::new(),
        };
        Question {
            ask: format!("{} {ask}", who.unwrap_or_default()),
            site,
            about: about.to_string(),
            quote: quote.lines().map(sanitize).collect::<Vec<_>>().join("\n"),
            no: ui::DO_NOT_ALLOW.to_string(),
            yes: yes.to_string(),
        }
    }

    /// The reader has answered the question that is there.
    pub(super) fn answer_program(&mut self, yes: bool) {
        let Some(r) = &mut self.programs.running else {
            return;
        };
        let Some(a) = r.asks.pop_front() else { return };
        // A page that went elsewhere meanwhile is not what the answer was about.
        let now = a.what.about().map(|tab| self.place_for(a.guest, tab));
        let Some(r) = &mut self.programs.running else {
            return;
        };
        if now.is_some_and(|p| p.ok() != a.place) {
            self.asked(a.guest, a.act, a.what);
            return;
        }
        let (right, place) = (Right::of(&a.what), a.place.as_ref());
        r.grants.answer(a.guest, right, place, yes, Instant::now());
        if yes {
            self.allow(a, "done, as you allowed");
        } else {
            r.no(&a, No::NotAllowed);
            self.note(&a, "refused by you");
        }
        self.ask_reader();
    }

    /// Note it down for the reader.
    fn note(&self, a: &Asked, came: &str) {
        let name = self.programs.running.as_ref().map(|r| r.name(a.guest));
        let mut line = format!("{} wanted to {}", name.unwrap_or_default(), verb(&a.what));
        let to = match &a.what {
            Act::Open(to) => on_the_web(to.as_str()).as_ref().and_then(site_of),
            _ => a.place.as_ref().map(|p| p.site.clone()),
        };
        if let Some(to) = to {
            line.push(' ');
            line.push_str(&to);
        }
        if let Act::Go(_, to) = &a.what
            && let Some(site) = on_the_web(to.as_str()).as_ref().and_then(site_of)
        {
            line.push_str(" to ");
            line.push_str(&site);
        }
        if let Act::Run(_, code) = &a.what {
            line.push_str(": ");
            line.extend(code.as_str().chars().take(300));
        }
        line.push_str(": ");
        line.push_str(came);
        self.net.note_program(&line);
    }

    // -- doing it -----------------------------------------------------------------

    fn allow(&mut self, a: Asked, note: &str) {
        self.note(&a, note);
        let guest = a.guest;
        let tab = match &a.what {
            Act::ListTabs => {
                let all = self.list_tabs(guest);
                if let Some(r) = &self.programs.running {
                    r.door.did(guest, a.act, Outcome::Tabs(all));
                }
                return;
            }
            Act::Open(to) => {
                let has = self.tabs.iter().filter(|t| t.owner == Some(guest)).count();
                let at = on_the_web(to.as_str()).filter(|_| has < MOST_TABS);
                let Some(at) = at else {
                    if let Some(r) = &self.programs.running {
                        r.no(&a, No::TooMany);
                    }
                    return;
                };
                let tab = self.new_tab(self.tabs.len());
                let Some(t) = self.tabs.get_mut(tab) else {
                    return;
                };
                (t.apart, t.owner) = (true, Some(guest));
                let id = t.id;
                self.programs.driven.insert(id.0);
                self.navigate(tab, Trip::typed(at));
                id
            }
            other => match other.about() {
                Some(tab) => TabId(tab.0),
                None => return,
            },
        };
        let now = Instant::now();
        let stage = match &a.what {
            Act::Open(_) => Stage::After,
            Act::Go(_, to) => {
                let i = self.tabs.iter().position(|t| t.id == tab);
                if let (Some(i), Some(at)) = (i, on_the_web(to.as_str())) {
                    self.programs.driven.insert(tab.0);
                    self.navigate(i, Trip::typed(at));
                }
                Stage::After
            }
            _ => Stage::Before,
        };
        self.programs.use_tab(tab);
        let Some(r) = &mut self.programs.running else {
            return;
        };
        if r.doing.len() >= MOST_DOING {
            r.no(&a, No::TooMany);
            return;
        }
        r.doing.push(Doing {
            asked: a,
            tab,
            stage,
            since: now,
            moved: now,
        });
    }

    fn list_tabs(&self, guest: GuestId) -> Bounded<Listed, MAX_TABS> {
        let one = |t: &super::TabState| {
            let web = t.at().filter(|at| site_of(at).is_some());
            // What is not on the web is said to be there and nothing more.
            let (title, address) = match web {
                Some(at) => {
                    let text = at.display().segments;
                    let text: String = text.iter().map(|s| s.text.as_str()).collect();
                    (self.title_of(t), text)
                }
                None => (px_brand::ui::NOT_ON_THE_WEB.to_string(), String::new()),
            };
            Listed {
                no: TabNo(t.id.0),
                title: BoundedStr::truncated(title),
                address: BoundedStr::truncated(address),
                own: t.owner == Some(guest),
            }
        };
        Bounded::truncated(self.tabs.iter().map(one).collect())
    }

    /// Get on with what is being done. Returns whether anything came of it.
    fn go_on(&mut self) -> bool {
        let Some(r) = &mut self.programs.running else {
            return false;
        };
        let doing = std::mem::take(&mut r.doing);
        let mut any = false;
        let mut left = Vec::new();
        // One thing at a time in each tab, in the order that they were asked for.
        let mut busy = HashSet::new();
        for d in doing {
            if !busy.insert(d.tab.0) {
                left.push(d);
                continue;
            }
            self.programs.use_tab(d.tab);
            match self.step(d) {
                Some(d) => left.push(d),
                None => any = true,
            }
        }
        if let Some(r) = &mut self.programs.running {
            left.append(&mut r.doing);
            r.doing = left;
        }
        any
    }

    /// One step of it. What is done is told to the program, and is no more.
    fn step(&mut self, mut d: Doing) -> Option<Doing> {
        let i = self.tabs.iter().position(|t| t.id == d.tab);
        let Some(i) = i else {
            self.end(&d, Outcome::No(No::NoSuchTab));
            return None;
        };
        let (doc, loads) = match self.tabs.get(i) {
            Some(t) => (t.doc, t.loading.is_some()),
            None => (None, false),
        };
        let late = d.since.elapsed() > PATIENCE;
        match &d.stage {
            Stage::Before => {
                let Some(doc) = doc else {
                    self.wake(i);
                    if late {
                        self.end(&d, Outcome::No(No::Failed));
                        return None;
                    }
                    return Some(d);
                };
                // It may have gone on to another site while it waited its turn.
                let now = self.place_for(d.asked.guest, TabNo(d.tab.0)).ok();
                if now != d.asked.place && !now.as_ref().is_some_and(|p| p.own) {
                    self.end(&d, Outcome::No(No::NotAllowed));
                    return None;
                }
                d.stage = self.do_in(doc, i, &d.asked.what);
                d.moved = Instant::now();
                Some(d)
            }
            Stage::Told(asked, _) => {
                if late || !self.docs.contains_key(asked) {
                    self.end(&d, Outcome::No(No::Failed));
                    return None;
                }
                Some(d)
            }
            Stage::After | Stage::Picture => {
                let settled = doc.is_some_and(|doc| {
                    let tree = self.tree_of(doc);
                    tree.iter().all(|d| self.is_settled(*d))
                });
                if loads || !settled {
                    d.moved = Instant::now();
                }
                if d.moved.elapsed() < QUIET && !late {
                    return Some(d);
                }
                if matches!(d.stage, Stage::Picture) {
                    let picture = doc.and_then(|d| self.picture_of(d));
                    if picture.is_none() && !late {
                        return Some(d);
                    }
                    let png = picture.and_then(|p| p.to_png().ok());
                    match (png, &self.programs.running) {
                        (Some(png), Some(r)) => r.in_pieces(&d.asked, &png, |bytes, last| {
                            Outcome::Picture { bytes, last }
                        }),
                        _ => self.end(&d, Outcome::No(No::Failed)),
                    }
                    return None;
                }
                let out = match &d.asked.what {
                    Act::Open(_) => Outcome::Opened(TabNo(d.tab.0)),
                    _ => Outcome::Done,
                };
                self.end(&d, out);
                None
            }
        }
    }

    fn end(&self, d: &Doing, outcome: Outcome) {
        if let Some(r) = &self.programs.running {
            r.door.did(d.asked.guest, d.asked.act, outcome);
        }
    }

    /// Do it in a page, and say what is to be waited for.
    fn do_in(&mut self, top: DocId, tab: usize, what: &Act) -> Stage {
        let ask = match what {
            Act::Read(_) => GuestAsk::Read,
            Act::Run(_, code) => {
                self.drive(top, tab);
                GuestAsk::Run(LongText::truncated(code.as_str().to_string()))
            }
            Act::Press(_, Spot::Element(n)) => {
                self.drive(top, tab);
                GuestAsk::Press(*n)
            }
            Act::Press(_, Spot::Point(x, y)) => {
                let (doc, at) = self.page_at(top, (*x, *y));
                self.drive(doc, tab);
                for kind in [Pointer::Move, Pointer::Down, Pointer::Up] {
                    self.tell_input(doc, Input::Pointer(kind, at, Mods::default()));
                }
                return Stage::After;
            }
            Act::Type(_, text, after) => {
                let focus = self.tabs.get(tab).and_then(|t| t.focus);
                let there = focus.filter(|d| self.docs.contains_key(d));
                let doc = there.filter(|d| self.root_of(*d) == top).unwrap_or(top);
                self.drive(doc, tab);
                if !text.as_str().is_empty() {
                    let text = LongText::truncated(text.as_str().to_string());
                    self.tell_input(doc, Input::Text(text));
                }
                let key = match after {
                    After::Nothing => None,
                    After::Enter => Some(Key::Enter),
                    After::Tab => Some(Key::Tab),
                    After::Escape => Some(Key::Escape),
                };
                if let Some(key) = key {
                    self.tell_input(doc, Input::Key(key, Mods::default(), Stroke::default()));
                    self.tell_input(doc, Input::KeyUp(key, Mods::default(), Stroke::default()));
                }
                return Stage::After;
            }
            Act::Scroll(_, by) => {
                let v = self.view();
                let (doc, at) = self.page_at(top, (v.w / 2, v.h / 2));
                self.turn_wheel(doc, at, (0, *by), (Mods::default(), Turning::Wheel));
                return Stage::After;
            }
            Act::Picture(_) => return Stage::Picture,
            Act::ListTabs | Act::Open(_) | Act::Go(..) => return Stage::After,
        };
        let page = top.page();
        self.pages.tell(ToPage::Guest { page, ask });
        Stage::Told(top, Vec::new())
    }

    /// A program acts in a page: it may go somewhere for that, and nothing else.
    fn drive(&mut self, doc: DocId, tab: usize) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.focus = Some(doc);
            self.programs.driven.insert(t.id.0);
        }
        if let Some(d) = self.docs.get_mut(&doc) {
            d.grants = super::pages::Grants {
                go: true,
                ..Default::default()
            };
        }
    }

    /// A page has something to say to a program.
    pub(super) fn told(&mut self, doc: DocId, bytes: &[u8], last: bool, fine: bool) {
        let Some(r) = &mut self.programs.running else {
            return;
        };
        let waits = |d: &Doing| matches!(d.stage, Stage::Told(of, _) if of == doc);
        let Some(i) = r.doing.iter().position(waits) else {
            return;
        };
        let Some(d) = r.doing.get_mut(i) else { return };
        let Stage::Told(_, said) = &mut d.stage else {
            return;
        };
        if said.len().saturating_add(bytes.len()) <= MOST_SAID {
            said.extend_from_slice(bytes);
        }
        if !last {
            return;
        }
        let said = std::mem::take(said);
        d.moved = Instant::now();
        match (&d.asked.what, fine) {
            (Act::Press(..), true) => {
                d.stage = Stage::After;
                return;
            }
            (Act::Press(..), false) => {
                let no = Outcome::No(No::NoSuchElement);
                r.door.did(d.asked.guest, d.asked.act, no);
            }
            (_, false) => {
                let no = Outcome::No(No::Failed);
                r.door.did(d.asked.guest, d.asked.act, no);
            }
            (_, true) => {
                let d = &r.doing[i];
                r.in_pieces(&d.asked, &said, |bytes, last| Outcome::Words {
                    bytes,
                    last,
                });
            }
        }
        r.doing.remove(i);
    }
}
