//! The pages of the window in processes of their own ([`px_broker::page`]).
//!
//! Each tab and origin has one, so what one site can do to the process that reads it is
//! done to that site's own pages and to nobody else's. There is always one more that has
//! begun and holds nothing, for the next site: starting one takes longer than drawing
//! most pages.
//!
//! # In step
//!
//! What the window says is held back while a process has not done what it was told
//! before, and movements of the pointer and the wheel are put together meanwhile. A slow
//! page is then behind by one step and not by everything that happened.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use px_broker::page::{Bell, Faces, Lost, PageProcess, program};
use px_broker::{Broker, MAX_CONTENT_PROCESSES};
use px_ipc::page::{
    FaceId, FromPage, GenericFace, Home, Input, NeedId, News, Opening, PageId, Pages, Pointer,
    ToPage, WordText,
};
use px_layout::fontset;
use px_text::sysfonts::GenericFamily;

struct Process {
    home: Home,
    process: PageProcess,
    pages: Vec<PageId>,
    /// What it is to be told once it has done the last.
    outbox: VecDeque<ToPage>,
    /// The last tick, and the last tock.
    ticks: (u32, u32),
    /// The page that waits for the reader, and with it all of them, and the number of its
    /// question.
    asks: Option<(PageId, u32)>,
    /// The page that waits for what it needs, and with it all of them.
    waits: Option<(PageId, NeedId)>,
}

impl Process {
    /// Let it go on. It hears nothing else until then.
    fn answer(&mut self, answer: Option<WordText>) {
        if let Some((page, number)) = self.asks.take() {
            self.process.tell(&ToPage::Answers {
                page,
                number,
                answer,
            });
        }
    }

    /// Say what comes of what it waits for at once, since it does nothing else until then.
    /// Whether that is what this was.
    fn give(&mut self, message: &ToPage) -> bool {
        let (of, last) = match message {
            ToPage::Head { page, need, .. } => ((*page, *need), false),
            ToPage::Part {
                page, need, last, ..
            } => ((*page, *need), *last),
            ToPage::Missing { page, need } => ((*page, *need), true),
            _ => return false,
        };
        if self.waits != Some(of) {
            return false;
        }
        self.process.tell(message);
        self.waits.take_if(|_| last);
        true
    }

    /// Have it go on without what this page waits for.
    fn go_without(&mut self, whose: PageId) {
        if let Some((page, need)) = self.waits.take_if(|(page, _)| *page == whose) {
            self.process.tell(&ToPage::Missing { page, need });
        }
    }
}

/// See the module documentation.
pub struct Remote {
    broker: Arc<Mutex<Broker>>,
    program: PathBuf,
    faces: Arc<dyn Faces>,
    bell: Bell,
    processes: Vec<Process>,
    /// One that holds nothing yet.
    spare: Option<PageProcess>,
    /// Pages whose process is gone, or never was.
    gone: Vec<PageId>,
    trouble: Option<&'static str>,
}

impl Remote {
    /// Processes of the program that was shipped with this one.
    #[must_use]
    pub fn new(faces: Arc<dyn Faces>) -> Remote {
        Remote::of(program().unwrap_or_default(), faces)
    }

    /// Processes of `program`, for tests that know where it is.
    #[must_use]
    pub fn of(program: PathBuf, faces: Arc<dyn Faces>) -> Remote {
        let mut r = Remote {
            broker: Arc::default(),
            program,
            faces,
            bell: Bell::default(),
            processes: Vec::new(),
            spare: None,
            gone: Vec::new(),
            trouble: None,
        };
        r.spare = Some(r.spawn());
        r
    }

    fn spawn(&self) -> PageProcess {
        PageProcess::spawn(&self.broker, &self.program, &self.faces, &self.bell)
    }

    /// The numbers of the processes that hold pages, for tests.
    #[must_use]
    pub fn process_ids(&self) -> Vec<u32> {
        let all = self.processes.iter();
        all.filter_map(|p| p.process.process_id()).collect()
    }
}

/// Put `next` together with the last thing that waits, where only what comes of both
/// matters.
fn join(last: &mut ToPage, next: &ToPage) -> bool {
    match (last, next) {
        (ToPage::Show { page: a, look }, ToPage::Show { page: b, look: new }) if a == b => {
            *look = *new;
            true
        }
        (
            ToPage::Input { page: a, input },
            ToPage::Input {
                page: b,
                input: new,
            },
        ) if a == b => match (&mut *input, new) {
            (Input::Pointer(Pointer::Move, _, m), Input::Pointer(Pointer::Move, _, n))
                if m == n =>
            {
                *input = new.clone();
                true
            }
            (Input::Wheel(at, by, m), Input::Wheel(to, more, n))
            | (Input::Notch(at, by, m), Input::Notch(to, more, n))
                if at == to && m == n =>
            {
                by.0 = by.0.saturating_add(more.0);
                by.1 = by.1.saturating_add(more.1);
                true
            }
            (Input::Drift(at, by), Input::Drift(to, more)) if at == to => {
                by.0 = by.0.saturating_add(more.0);
                by.1 = by.1.saturating_add(more.1);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

impl Pages for Remote {
    fn open(&mut self, page: PageId, home: &Home, opening: Opening) {
        // Pages of ours are nobody's secret, so one process has them all.
        let home = Home {
            group: if home.site.is_empty() { 0 } else { home.group },
            site: home.site.clone(),
        };
        let there = self.processes.iter().position(|p| p.home == home);
        let at = match there {
            Some(i) => i,
            None if self.processes.len() + 1 >= MAX_CONTENT_PROCESSES => {
                // It is not put in with another site to stay under a limit.
                self.trouble = Some(px_brand::ui::TOO_MANY_PAGES);
                self.gone.push(page);
                return;
            }
            None => {
                let process = self.spare.take().unwrap_or_else(|| self.spawn());
                self.spare = Some(self.spawn());
                self.processes.push(Process {
                    home,
                    process,
                    pages: Vec::new(),
                    outbox: VecDeque::new(),
                    ticks: (0, 0),
                    asks: None,
                    waits: None,
                });
                self.processes.len() - 1
            }
        };
        if let Some(p) = self.processes.get_mut(at) {
            p.pages.push(page);
            p.outbox.push_back(ToPage::Open { page, opening });
        }
    }

    fn tell(&mut self, message: ToPage) {
        let Some(page) = message.page() else { return };
        let Some(i) = self.processes.iter().position(|p| p.pages.contains(&page)) else {
            return;
        };
        if let ToPage::Answers { number, answer, .. } = message {
            if let Some(p) = self.processes.get_mut(i)
                && p.asks == Some((page, number))
            {
                p.answer(answer);
            }
            return;
        }
        if let Some(p) = self.processes.get_mut(i) {
            if p.give(&message) {
                return;
            }
            if matches!(message, ToPage::Close { .. } | ToPage::Stop { .. }) {
                p.go_without(page);
            }
        }
        if matches!(message, ToPage::Close { .. })
            && let Some(p) = self.processes.get_mut(i)
        {
            // The others are not to wait for what nobody is asked any more.
            if p.asks.is_some_and(|(q, _)| q == page) {
                p.answer(None);
            }
            p.pages.retain(|q| *q != page);
            if p.pages.is_empty() {
                // With its last page a process goes, whatever it is doing.
                self.processes.remove(i);
                return;
            }
        }
        // One that does not answer yet can be shown scrolled all the same.
        if let ToPage::Input { page, input } = &message
            && let Some((point, by, mods)) = input.turn()
            && let Some(p) = self.processes.get_mut(i)
            && p.ticks.0 != p.ticks.1
        {
            let by = if mods.shift && by.0 == 0 {
                (by.1, 0)
            } else {
                by
            };
            p.process.tell(&ToPage::Ahead {
                page: *page,
                point,
                by,
            });
        }
        if let Some(p) = self.processes.get_mut(i)
            && !p.outbox.back_mut().is_some_and(|last| join(last, &message))
        {
            p.outbox.push_back(message);
        }
    }

    fn flush(&mut self) {
        for p in &mut self.processes {
            if p.outbox.is_empty() || p.ticks.0 != p.ticks.1 {
                continue;
            }
            for message in p.outbox.drain(..) {
                p.process.tell(&message);
            }
            p.ticks.0 = p.ticks.0.wrapping_add(1);
            p.process.tell(&ToPage::Tick(p.ticks.0));
        }
    }

    fn news(&mut self) -> Vec<News> {
        let mut out: Vec<News> = self.gone.drain(..).map(News::Gone).collect();
        let mut faults = Vec::new();
        let mut answered = false;
        self.processes.retain_mut(|p| {
            loop {
                match p.process.hear() {
                    Ok(Some(FromPage::Tock(n))) => {
                        if n != p.ticks.0 {
                            faults.push(Lost::Protocol);
                            break;
                        }
                        p.ticks.1 = n;
                        answered = true;
                    }
                    Ok(Some(message)) => {
                        if let FromPage::Asks { page, number, .. } = &message {
                            p.asks = Some((*page, *number));
                            if !p.pages.contains(page) {
                                p.answer(None);
                            }
                        }
                        if let FromPage::Waits { page, need } = &message {
                            p.waits = Some((*page, *need));
                            if !p.pages.contains(page) {
                                p.go_without(*page);
                            }
                            continue;
                        }
                        // Not what it still had to say of one that has been closed.
                        if message.page().is_some_and(|q| p.pages.contains(&q)) {
                            out.push(News::Said(message));
                        }
                    }
                    Ok(None) => return true,
                    Err(why) => {
                        faults.push(why);
                        break;
                    }
                }
            }
            out.extend(p.pages.drain(..).map(News::Gone));
            false
        });
        for why in faults {
            self.trouble = match why {
                Lost::Missing => Some(px_brand::ui::NO_READER),
                Lost::Unconfined => Some(px_brand::ui::NO_SANDBOX),
                Lost::Ended | Lost::Protocol => None,
            };
        }
        if answered {
            // What waited for that goes now: nobody comes back for it when that was all that
            // was said.
            self.flush();
        }
        out
    }

    fn is_settled(&self, page: PageId) -> bool {
        let p = self.processes.iter().find(|p| p.pages.contains(&page));
        p.is_none_or(|p| p.outbox.is_empty() && p.ticks.0 == p.ticks.1)
    }

    fn wait(&mut self, at_most: Duration) {
        self.bell.wait(at_most);
    }

    fn trouble(&self) -> Option<String> {
        self.trouble.map(str::to_string)
    }
}

/// The installed fonts of this computer, out of `px-layout`'s registry (see
/// [`crate::fonts::install_system_generics`]).
pub struct SystemFaces;

/// The order of `px_ipc::page::GenericFace::family`.
const FAMILIES: [GenericFamily; 6] = [
    GenericFamily::Serif,
    GenericFamily::SansSerif,
    GenericFamily::Monospace,
    GenericFamily::Cursive,
    GenericFamily::Fantasy,
    GenericFamily::SystemUi,
];

impl Faces for SystemFaces {
    fn generics(&self) -> Vec<GenericFace> {
        let mut out = Vec::new();
        for (i, family) in FAMILIES.into_iter().enumerate() {
            for f in fontset::system_faces(family) {
                out.push(GenericFace {
                    family: u8::try_from(i).unwrap_or(u8::MAX),
                    weight: f.weight,
                    italic: f.style != fontset::FaceStyle::Normal,
                    face: FaceId(f.font.0),
                });
            }
        }
        out
    }

    fn find(&self, c: char, bold: bool, italic: bool) -> Option<FaceId> {
        fontset::fallback(c, bold, italic).map(|f| FaceId(f.0))
    }

    fn read(&self, face: FaceId) -> Option<Arc<[u8]>> {
        let face = fontset::web_face(px_text::FontId(face.0))?;
        Some(Arc::clone(face.font.bytes()))
    }
}
