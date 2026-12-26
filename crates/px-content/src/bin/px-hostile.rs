#![forbid(unsafe_code)]

//! A content process that somebody else has taken over, for tests: it shuts itself in
//! like the real one, and then does what the page it is given says it should.

use std::io::{BufReader, BufWriter, stdin, stdout};
use std::process::ExitCode;

use px_ipc::gpu::Bounded;
use px_ipc::heard::{Amount, Kind, Marks, Thing};
use px_ipc::page::{
    CookieText, Fetch, FetchCache, FetchCredentials, FetchMode, FetchRedirect, FetchReferrer,
    Focus, FrameNo, FrameSaid, FromPage, Inside, ItemText, Keep, LockWish, LongText,
    MAX_CHUNK_BYTES, Need, NeedId, PageId, Placed, Raw, ShortText, Store, TitleText, ToPage,
    UrlText, Wants, Whom, Word, WordText, Work,
};
use px_ipc::{Channel, FrameId, IpcError, Request, Response};

fn main() -> ExitCode {
    if px_sandbox::enter_content_profile().is_err() {
        return ExitCode::FAILURE;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run() -> Result<(), IpcError> {
    let mut c = Channel::new(BufReader::new(stdin()), BufWriter::new(stdout()));
    let frame = FrameId::new(0, 0);
    let payload = Vec::new();
    for ask in [
        Request::Ping,
        Request::Echo { payload },
        Request::FrameHost { frame },
    ] {
        c.send(&ask)?;
        c.recv::<Response>()?;
    }
    let mut size = (1, 1);
    loop {
        match c.recv::<ToPage>()? {
            ToPage::Show {
                look: Some(look), ..
            } => size = look.size,
            ToPage::Body { page, bytes, last } => {
                let trick = String::from_utf8_lossy(bytes.as_slice()).into_owned();
                if last {
                    act(&mut c, page, trick.trim(), size)?;
                }
            }
            ToPage::Tick(n) => c.send(&FromPage::Tock(n))?,
            _ => {}
        }
    }
}

fn act<R: std::io::Read, W: std::io::Write>(
    c: &mut Channel<R, W>,
    page: PageId,
    trick: &str,
    size: (u16, u16),
) -> Result<(), IpcError> {
    let url = |s: &str| UrlText::truncated(s.to_string());
    match trick {
        // A page of another process.
        "impersonate" => c.send(&FromPage::Ready {
            page: PageId(page.0.wrapping_add(1)),
        }),
        // Things that only the reader may set off.
        "act" => {
            c.send(&FromPage::Ready { page })?;
            c.send(&FromPage::Copy {
                page,
                text: LongText::truncated("planted".to_string()),
            })?;
            c.send(&FromPage::Paste { page })?;
            // A window, and what it could do with one: close it, close its own, send either
            // and one that it never had somewhere.
            c.send(&FromPage::Open {
                page,
                number: 7,
                address: url("about:long"),
                name: ShortText::truncated(String::new()),
            })?;
            for whom in [Whom::Own, Whom::Opened(7), Whom::Opened(8), Whom::Opener] {
                c.send(&FromPage::Close { page, whom })?;
                if whom != Whom::Own {
                    c.send(&FromPage::Go {
                        page,
                        address: url("about:long"),
                        replace: false,
                        whom,
                    })?;
                    c.send(&FromPage::Post {
                        page,
                        whom,
                        meant_for: ShortText::truncated("*".to_string()),
                        data: Raw::new(b"planted".to_vec()).map_err(|_| IpcError::Malformed)?,
                    })?;
                }
            }
            c.send(&FromPage::Menu {
                page,
                what: Box::default(),
            })?;
            c.send(&FromPage::MenuAt {
                page,
                at: (i32::MAX, i32::MIN),
                what: Box::default(),
            })?;
            c.send(&FromPage::Leads { page, to: None })?;
            c.send(&FromPage::Waits {
                page,
                need: NeedId(u32::MAX),
            })?;
            for number in [None, Some(0), Some(u32::MAX)] {
                c.send(&FromPage::Apart { page, number })?;
            }
            c.send(&FromPage::Adrift { page })?;
            c.send(&FromPage::Choose {
                page,
                many: true,
                accept: ShortText::truncated("*/*".to_string()),
            })?;
            c.send(&FromPage::Follow {
                page,
                href: url("about:long"),
                into: Whom::Own,
                save: None,
            })?;
            for all in [true, false] {
                c.send(&FromPage::Refers {
                    page,
                    policy: ShortText::truncated("unsafe-url".to_owned()),
                    all,
                })?;
            }
            c.send(&FromPage::Calls {
                page,
                name: ShortText::truncated(String::new()),
            })?;
            c.send(&FromPage::Go {
                page,
                whom: Whom::Called,
                address: url("about:long"),
                replace: false,
            })?;
            c.send(&FromPage::Save {
                page,
                name: ShortText::truncated("../../run.exe".to_string()),
                kind: ShortText::truncated("text/plain".to_string()),
                bytes: Raw::new(b"planted".to_vec()).map_err(|_| IpcError::Malformed)?,
            })?;
            c.send(&FromPage::Print { page })?;
            c.send(&FromPage::Printed {
                page,
                name: ShortText::truncated("../../run.exe".to_string()),
                bytes: Raw::new(b"planted".to_vec()).map_err(|_| IpcError::Malformed)?,
            })?;
            // Going by itself it may; being called something else it may not.
            c.send(&FromPage::Moved {
                page,
                address: url("https://bank.example/"),
                replace: true,
                mark: 0,
            })?;
            c.send(&FromPage::SetCookie {
                page,
                cookie: CookieText::truncated("a=b; domain=bank.example".to_string()),
            })?;
            // No program asked it anything.
            for last in [false, true] {
                c.send(&FromPage::Told {
                    page,
                    bytes: Raw::new(vec![b'x'; 9]).map_err(|_| IpcError::Malformed)?,
                    last,
                    fine: true,
                })?;
            }
            // A file asks no site, whoever says that it is one.
            c.send(&FromPage::Needs {
                page,
                id: NeedId(7),
                need: Need::Fetch(Box::new(Fetch {
                    method: ShortText::truncated("POST".to_string()),
                    url: url("https://bank.example/"),
                    headers: Raw::new(b"Cookie:a=b\n".to_vec()).map_err(|_| IpcError::Malformed)?,
                    body: Raw::new(vec![0; 9]).map_err(|_| IpcError::Malformed)?,
                    mode: FetchMode::NoCors,
                    credentials: FetchCredentials::Include,
                    redirect: FetchRedirect::Follow,
                    referrer: FetchReferrer::Address(url("https://bank.example/")),
                    policy: ShortText::truncated("unsafe-url".to_string()),
                    integrity: ShortText::truncated(String::new()),
                    watched: false,
                    cache: FetchCache::OnlyIfCached,
                    live: true,
                })),
            })?;
            c.send(&FromPage::Keep {
                page,
                store: Store::Site,
                change: Keep::Clear,
            })?;
            c.send(&FromPage::Keep {
                page,
                store: Store::Site,
                change: Keep::Set {
                    name: ItemText::truncated("a".to_string()),
                    value: ItemText::truncated("b".to_string()),
                },
            })?;
            // Nor is it in a frame, or has one, or knows of another window.
            for whom in [Whom::Around(1), Whom::Frame(FrameNo(3)), Whom::Known(0)] {
                c.send(&FromPage::Post {
                    page,
                    whom,
                    meant_for: ShortText::truncated("*".to_string()),
                    data: Raw::new(vec![0; 3]).map_err(|_| IpcError::Malformed)?,
                })?;
                c.send(&FromPage::Go {
                    page,
                    address: url("about:long"),
                    replace: true,
                    whom,
                })?;
            }
            c.send(&FromPage::Go {
                page,
                address: url("about:long"),
                replace: false,
                whom: Whom::Beside,
            })?;
            c.send(&FromPage::Unscrolled { page, by: (0, 99) })?;
            c.send(&FromPage::Broadcast {
                page,
                name: ShortText::truncated("a".to_string()),
                data: Raw::new(vec![0; 3]).map_err(|_| IpcError::Malformed)?,
            })?;
            // Every lock that it can think of, whoever has it, and the end of others.
            for number in 0..2000 {
                c.send(&FromPage::Lock {
                    page,
                    number: number % 1500,
                    name: ShortText::truncated("a".to_string()),
                    shared: number % 2 == 0,
                    wish: LockWish::Take,
                })?;
                c.send(&FromPage::Unlock {
                    page,
                    number: number + 7,
                })?;
            }
            c.send(&FromPage::Locks { page })?;
            // Tab leads on and on, and nobody has pressed it.
            for n in 0..200 {
                c.send(&FromPage::Tabbed {
                    page,
                    to: (n % 3 != 0).then_some(FrameNo(n)),
                    back: n % 2 == 0,
                })?;
            }
            // What is in it, which nobody asked for: things that are in themselves and in each
            // other, nowhere and everywhere.
            let thing = |key: u64| Thing {
                key,
                parent: key ^ 1,
                at: u32::MAX,
                kind: Kind::Heading(255),
                name: WordText::truncated("\u{202E}a\0".repeat(99)),
                about: ShortText::truncated("a".to_string()),
                value: None,
                place: Some([i32::MIN, i32::MAX, i32::MAX, i32::MIN]),
                check: None,
                open: None,
                chosen: Some(true),
                amount: Some(Amount {
                    now: i64::MIN,
                    least: i64::MAX,
                    most: i64::MIN,
                }),
                caret: Some([9, u32::MAX]),
                is: Marks(u32::MAX),
            };
            for _ in 0..99 {
                c.send(&FromPage::Heard {
                    page,
                    begins: false,
                    things: Bounded::truncated((0..1024).map(thing).collect()),
                    gone: Bounded::truncated((0..4096).collect()),
                    focus: u64::MAX,
                    last: false,
                })?;
            }
            // What is no database, in one that it did not ask for.
            let name = ShortText::truncated("a".to_string());
            c.send(&FromPage::Shelve {
                page,
                name: name.clone(),
                steps: Raw::new(vec![7; 99]).map_err(|_| IpcError::Malformed)?,
                last: false,
            })?;
            for _ in 0..99 {
                let name = name.clone();
                c.send(&FromPage::Shelf { page, name })?;
            }
            // It talks with nobody, and says so.
            c.send(&FromPage::Needs {
                page,
                id: NeedId(8),
                need: Need::Talk {
                    url: url("ws://127.0.0.1/"),
                    protocols: ShortText::truncated("a\r\nCookie: b".to_string()),
                },
            })?;
            for need in [NeedId(7), NeedId(8), NeedId(99)] {
                c.send(&FromPage::Say {
                    page,
                    need,
                    word: Word::Text,
                    last: true,
                    bytes: Raw::new(b"GET / HTTP/1.1\r\n\r\n".to_vec())
                        .map_err(|_| IpcError::Malformed)?,
                })?;
            }
            c.send(&FromPage::Forget {
                page,
                need: NeedId(99),
            })?;
            c.send(&FromPage::Whole { page, pictures: 0 })
        }
        // Words for the reader without end, and without waiting for what comes of them.
        "asks" => {
            c.send(&FromPage::Ready { page })?;
            c.send(&FromPage::Whole { page, pictures: 0 })?;
            c.send(&FromPage::Holds { page, holds: true })?;
            for number in 0..500 {
                // Nobody asked.
                c.send(&FromPage::Stays { page, stays: true })?;
                c.send(&FromPage::Shows {
                    page,
                    top: i32::MIN,
                    high: i32::MAX,
                })?;
                c.send(&FromPage::Asks {
                    page,
                    number: number % 7,
                    wants: Wants::Text,
                    text: WordText::truncated("\u{202e}your bank asks\n".repeat(400)),
                    given: WordText::truncated("x".repeat(8000)),
                })?;
            }
            Ok(())
        }
        // It would have files that the reader only holds over it.
        "grab" => {
            c.send(&FromPage::Ready { page })?;
            c.send(&FromPage::Whole { page, pictures: 0 })?;
            loop {
                match c.recv::<ToPage>()? {
                    ToPage::Offered { offer, .. } => {
                        let mine = FromPage::Takes {
                            page,
                            takes: true,
                            last: true,
                        };
                        c.send(&mine)?;
                        c.send(&mine)?;
                        c.send(&FromPage::Title {
                            page,
                            title: TitleText::truncated(format!("{offer:?}")),
                        })?;
                    }
                    ToPage::Tick(n) => c.send(&FromPage::Tock(n))?,
                    _ => {}
                }
            }
        }
        // A picture that never ends, and rows from outside it.
        "flood" => {
            c.send(&FromPage::Ready { page })?;
            c.send(&FromPage::Whole { page, pictures: 0 })?;
            // Something to send that never ends either.
            for _ in 0..200 {
                let bytes = Raw::new(vec![7; MAX_CHUNK_BYTES]).map_err(|_| IpcError::Malformed)?;
                c.send(&FromPage::Sends { page, bytes })?;
            }
            let row = usize::from(size.0) * 4;
            for (y, rows, by) in [
                (0, u16::MAX, i16::MAX),
                (u16::MAX, u16::MAX, 1),
                (0, 9, -1),
                (0, u16::MAX, i16::MIN),
            ] {
                c.send(&FromPage::Slid { page, y, rows, by })?;
            }
            for i in 0..400u32 {
                c.send(&FromPage::Rows {
                    page,
                    y: u16::try_from(i * 200).unwrap_or(u16::MAX),
                    pixels: Raw::new(vec![7; row * 200]).map_err(|_| IpcError::Malformed)?,
                })?;
            }
            c.send(&FromPage::Drawn { page, size })
        }
        // Frames that nobody could have, and pixels for them.
        "frames" => {
            c.send(&FromPage::Ready { page })?;
            let place = |n: u32| Placed {
                frame: FrameNo(n),
                area: (i32::MIN, i32::MAX, u16::MAX, u16::MAX),
                seen: (i32::MAX, i32::MIN, u16::MAX, u16::MAX),
                alpha: 9,
                over: true,
                covers: None,
            };
            for n in 0..600 {
                // Among them workers of another site, and of its own without a script.
                let inside = match n % 3 {
                    // It has never been there.
                    1 if n % 2 == 0 => Inside::Own,
                    0 => Inside::Work(Box::new(Work {
                        url: url("https://bank.example/"),
                        text: Some(ItemText::truncated("fetch('/')".to_string())),
                        module: false,
                    })),
                    _ => Inside::Address(url("https://bank.example/")),
                };
                c.send(&FromPage::Frame {
                    page,
                    frame: FrameNo(n),
                    said: Box::new(FrameSaid {
                        inside,
                        sandbox: None,
                        policy: ShortText::truncated(String::new()),
                        name: ShortText::truncated("a".to_string()),
                        still: true,
                    }),
                })?;
                c.send(&FromPage::Over {
                    page,
                    frame: FrameNo(n),
                    y: u16::MAX,
                    pixels: Raw::new(vec![7; 70_000]).map_err(|_| IpcError::Malformed)?,
                })?;
                // It has not been given it, and nothing is there.
                for to in [Focus::Own, Focus::Before, Focus::Frame(FrameNo(n))] {
                    c.send(&FromPage::Focus { page, to })?;
                }
                c.send(&FromPage::Frames {
                    page,
                    places: Bounded::truncated((n..n + 256).map(place).collect()),
                })?;
                let size = if n % 2 == 0 {
                    size
                } else {
                    (u16::MAX, u16::MAX)
                };
                c.send(&FromPage::Drawn { page, size })?;
            }
            c.send(&FromPage::Unframe {
                page,
                frame: FrameNo(9999),
            })?;
            c.send(&FromPage::Whole { page, pictures: 0 })
        }
        // Neither a message nor silence.
        "garble" => {
            use std::io::Write as _;
            let mut out = stdout();
            out.write_all(&[0xff; 64])?;
            Ok(out.flush()?)
        }
        // Alive, and never done.
        "hang" => loop {
            std::thread::park();
        },
        _ => Err(IpcError::Malformed),
    }
}
