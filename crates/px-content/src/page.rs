//! The page half of the content process (ADR 057): the pipe, the clock and the fonts
//! around `px_page::Host`, which reads the pages.
//!
//! One thread reads the pipe and one does everything else. The reader never waits for
//! the other: while a page is being laid out that needs a font, the answer to that has to
//! get past whatever else was said before it.

use std::collections::HashMap;
use std::io::{BufReader, Empty, Read, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use px_ipc::page::{FaceId, FromPage, Head, Need, NeedId, PageId, ToPage, Wants, WordText};
use px_ipc::{Channel, IpcError};
use px_layout::fontset::{self, FaceStyle, GenericFace};
use px_page::{Ahead, Asker, Host, Question, Waiter};
use px_text::FontId;
use px_text::sysfonts::GenericFamily;

/// The largest font file that is taken in.
const MAX_FACE_BYTES: usize = 64 << 20;

/// How long a script waits for an answer from the network.
const MAX_WAIT: Duration = Duration::from_secs(30);

type Out<W> = Arc<Mutex<Channel<Empty, W>>>;

fn say<W: Write>(out: &Out<W>, message: &FromPage) -> Result<(), IpcError> {
    out.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .send(message)
}

/// Hold pages until the broker closes the channel.
pub fn serve<R, W>(reader: R, writer: W) -> Result<(), IpcError>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (to_host, inbox) = channel();
    let (to_fonts, answers) = channel();
    let (to_script, answered) = channel();
    let (to_waiting, came) = channel();
    let awaited = Arc::new(Mutex::new(None));
    let ahead = Ahead::default();
    let (wheel, turned) = channel();
    let (heard, is_awaited) = (ahead.clone(), Arc::clone(&awaited));
    std::thread::spawn(move || {
        let mut inbound = Channel::new(BufReader::new(reader), std::io::sink());
        loop {
            let message = inbound.recv::<ToPage>();
            let finished = message.is_err();
            if message.as_ref().is_ok_and(|m| heard.hear(m)) && wheel.send(()).is_err() {
                return;
            }
            let to = match &message {
                Ok(ToPage::Face(_) | ToPage::FaceBytes { .. }) => &to_fonts,
                Ok(ToPage::Answers { .. }) => &to_script,
                Ok(m) if need_of(m).is_some_and(|n| *held(&is_awaited) == Some(n)) => &to_waiting,
                _ => &to_host,
            };
            // Nobody has to be waiting for an answer.
            let must = std::ptr::eq(to, &to_fonts) || std::ptr::eq(to, &to_host);
            let gone = to.send(message).is_err() && must;
            if gone || finished {
                return;
            }
        }
    });
    let out: Out<W> = Arc::new(Mutex::new(Channel::new(std::io::empty(), writer)));
    // Real pages name families the bundled set does not have; they are drawn in the
    // bundled Noto Sans rather than in the conformance fallback.
    px_layout::text::set_web_fallback(true);
    let (seen, shown) = (ahead.clone(), Arc::clone(&out));
    std::thread::Builder::new()
        .name("ahead".into())
        .spawn(move || look_ahead(&turned, &seen, &shown))
        .map_err(IpcError::Io)?;
    let asker = asker(Arc::clone(&out), answered);
    let waiter = waiter(Arc::clone(&out), awaited, came);
    let pages = move || {
        let fonts = Fonts::new(Arc::clone(&out), answers);
        hold(&inbox, &out, ahead, fonts, (asker, waiter))
    };
    // Scripts may go deeper than the stack a program begins with.
    std::thread::Builder::new()
        .name("pages".into())
        .stack_size(px_script::Limits::PAGE_STACK_BYTES)
        .spawn(pages)
        .map_err(IpcError::Io)?
        .join()
        // A panic ends the process, as it would have in `main`.
        .unwrap_or_else(|_| std::process::abort())
}

/// Says what a page has for the reader and waits. The window answers for each question of a
/// page it knows, and for one of a page that it does not know any more.
fn asker<W: Write + Send + 'static>(
    out: Out<W>,
    answered: Receiver<Result<ToPage, IpcError>>,
) -> Asker {
    let waits = Mutex::new((0u32, answered));
    Arc::new(move |page: PageId, q: Question| {
        let mut waits = waits.lock().ok()?;
        let (last, answered) = &mut *waits;
        *last = last.wrapping_add(1);
        let asks = FromPage::Asks {
            page,
            number: *last,
            wants: match q.wants {
                px_script::Wants::Nothing => Wants::Nothing,
                px_script::Wants::Word => Wants::Word,
                px_script::Wants::Text => Wants::Text,
            },
            text: WordText::truncated(q.text),
            given: WordText::truncated(q.given),
        };
        say(&out, &asks).ok()?;
        loop {
            // With the window gone there is no answer, and nothing left to wait for.
            if let Ok(ToPage::Answers { number, answer, .. }) = answered.recv().ok()?
                && number == *last
            {
                return answer.map(WordText::into_string);
            }
        }
    })
}

/// What a page needs that this is about.
fn need_of(message: &ToPage) -> Option<(PageId, NeedId)> {
    match message {
        ToPage::Head { page, need, .. }
        | ToPage::Part { page, need, .. }
        | ToPage::Missing { page, need } => Some((*page, *need)),
        _ => None,
    }
}

type Awaited = Arc<Mutex<Option<(PageId, NeedId)>>>;

fn held(awaited: &Awaited) -> std::sync::MutexGuard<'_, Option<(PageId, NeedId)>> {
    awaited.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks for something and waits until it is here, with everything else in the process
/// (ADR 136).
fn waiter<W: Write + Send + 'static>(
    out: Out<W>,
    awaited: Awaited,
    came: Receiver<Result<ToPage, IpcError>>,
) -> Waiter {
    // The needs of pages count up, and these down.
    let waits = Mutex::new((u32::MAX, came));
    Arc::new(move |page: PageId, before: Vec<FromPage>, need: Need| {
        let mut waits = waits.lock().ok()?;
        let (next, came) = &mut *waits;
        let id = NeedId(*next);
        *next = next.wrapping_sub(1);
        // What came too late for the last one.
        while came.try_recv().is_ok() {}
        *held(&awaited) = Some((page, id));
        let answer = wait(&out, came, (page, id), before, need);
        *held(&awaited) = None;
        answer
    })
}

fn wait<W: Write>(
    out: &Out<W>,
    came: &Receiver<Result<ToPage, IpcError>>,
    (page, id): (PageId, NeedId),
    before: Vec<FromPage>,
    need: Need,
) -> Option<(Option<Head>, Vec<u8>)> {
    say(out, &FromPage::Waits { page, need: id }).ok()?;
    for message in before {
        say(out, &message).ok()?;
    }
    say(out, &FromPage::Needs { page, id, need }).ok()?;
    let until = Instant::now() + MAX_WAIT;
    let (mut head, mut body) = (None, Vec::new());
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match came.recv_timeout(left).ok()?.ok()? {
            m if need_of(&m) != Some((page, id)) => {}
            ToPage::Head { head: h, .. } => head = Some(*h),
            ToPage::Part { bytes, last, .. } => {
                if body.len() + bytes.as_slice().len() > px_page::MAX_DATA_BYTES {
                    return None;
                }
                body.extend_from_slice(bytes.as_slice());
                if last {
                    return Some((head, body));
                }
            }
            _ => return None,
        }
    }
}

/// Show pages that are busy where the reader scrolls them to.
fn look_ahead<W: Write>(turned: &Receiver<()>, ahead: &Ahead, out: &Out<W>) {
    while turned.recv().is_ok() {
        loop {
            match ahead.look(|m| say(out, m)) {
                Ok(Some(wait)) => std::thread::sleep(wait),
                Ok(None) => break,
                // The window is gone, which the thread that has the pages sees too.
                Err(_) => return,
            }
        }
    }
}

fn hold<W: Write + Send + 'static>(
    inbox: &Receiver<Result<ToPage, IpcError>>,
    out: &Out<W>,
    ahead: Ahead,
    fonts: Fonts<W>,
    (asker, waiter): (Asker, Waiter),
) -> Result<(), IpcError> {
    let mut host = Host::with(ahead.clone());
    host.draw_from(|bytes| getrandom::fill(bytes).is_ok());
    host.ask_with(asker);
    host.wait_with(waiter);
    // A script that does not end takes this process with it, and the window says so.
    crate::watchdog::spawn(host.heartbeat(), crate::watchdog::default_limit())
        .map_err(IpcError::Io)?;
    let mut fonts = Some(fonts);
    let mut said = Vec::new();
    loop {
        let message = match host.wakes() {
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(wait) => inbox.recv_timeout(wait),
        };
        match message {
            Ok(Ok(message)) => {
                if matches!(message, ToPage::Begin { .. })
                    && let Some(f) = fonts.take()
                {
                    f.install(&message);
                }
                host.take(message, &mut said)
                    .map_err(|_| IpcError::Malformed)?;
            }
            Ok(Err(IpcError::PeerClosed)) | Err(RecvTimeoutError::Disconnected) => {
                return Ok(());
            }
            Ok(Err(e)) => return Err(e),
            Err(RecvTimeoutError::Timeout) => host.on_time(&mut said),
        }
        for message in said.drain(..) {
            say(out, &message)?;
        }
        ahead.said();
    }
}

/// The fonts of this computer, which the broker is asked for.
struct Fonts<W: Write> {
    out: Out<W>,
    answers: Mutex<Receiver<Result<ToPage, IpcError>>>,
    known: Mutex<HashMap<FaceId, Option<FontId>>>,
}

impl<W: Write + Send + 'static> Fonts<W> {
    fn new(out: Out<W>, answers: Receiver<Result<ToPage, IpcError>>) -> Fonts<W> {
        Fonts {
            out,
            answers: Mutex::new(answers),
            known: Mutex::default(),
        }
    }

    /// Have layout ask here for what the bundled fonts lack, when a page first needs it.
    fn install(self, begin: &ToPage) {
        let ToPage::Begin {
            generics, others, ..
        } = begin
        else {
            return;
        };
        let fonts = Arc::new(self);
        let faces = generics.as_slice().to_vec();
        if !faces.is_empty() {
            let fonts = Arc::clone(&fonts);
            fontset::set_system_source(Some(Box::new(move |family| {
                let mine = faces.iter().filter(|f| f.family == number_of(family));
                mine.filter_map(|f| {
                    Some(GenericFace {
                        weight: f.weight,
                        style: if f.italic {
                            FaceStyle::Italic
                        } else {
                            FaceStyle::Normal
                        },
                        font: fonts.read(f.face)?,
                    })
                })
                .collect()
            })));
        }
        if *others {
            fontset::set_fallback(Some(Box::new(move |c, bold, italic| {
                fonts.find(c, bold, italic)
            })));
        }
    }

    fn find(&self, c: char, bold: bool, italic: bool) -> Option<FontId> {
        let answers = self.answers.lock().ok()?;
        say(&self.out, &FromPage::FindFace { c, bold, italic }).ok()?;
        let face = match answers.recv() {
            Ok(Ok(ToPage::Face(face))) => face?,
            _ => return None,
        };
        drop(answers);
        self.read(face)
    }

    fn read(&self, face: FaceId) -> Option<FontId> {
        // The bundled ones have the same numbers everywhere.
        if face.0 < fontset::WEB_BASE {
            return Some(FontId(face.0));
        }
        let mut known = self.known.lock().ok()?;
        if let Some(font) = known.get(&face) {
            return *font;
        }
        let font = self.fetch(face);
        known.insert(face, font);
        font
    }

    fn fetch(&self, face: FaceId) -> Option<FontId> {
        let answers = self.answers.lock().ok()?;
        say(&self.out, &FromPage::ReadFace(face)).ok()?;
        let mut file = Vec::new();
        loop {
            let Ok(Ok(ToPage::FaceBytes { bytes, last })) = answers.recv() else {
                return None;
            };
            if file.len() + bytes.as_slice().len() <= MAX_FACE_BYTES {
                file.extend_from_slice(bytes.as_slice());
            }
            if last {
                return fontset::register_font(&file).ok();
            }
        }
    }
}

/// The number a family has in `px_ipc::page::GenericFace`.
fn number_of(family: GenericFamily) -> u8 {
    match family {
        GenericFamily::Serif => 0,
        GenericFamily::SansSerif => 1,
        GenericFamily::Monospace => 2,
        GenericFamily::Cursive => 3,
        GenericFamily::Fantasy => 4,
        GenericFamily::SystemUi => 5,
    }
}
