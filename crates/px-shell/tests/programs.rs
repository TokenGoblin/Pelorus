#![cfg(all(feature = "testing", feature = "mcp"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Programs that use the browser (build-spec §7, ADR 078): what they can do before the
//! reader has said anything, after a no and after a yes, and what no yes gives them.

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_broker::guests::News;
use px_ipc::mcp::{Act, ActId, After, GuestId, No, Outcome, Spot, TabNo};
use px_ipc::script::BoundedStr;
use px_shell::shell::programs::Door;
use px_shell::web::Net;
use px_shell::{Location, Shell, Target};
use px_ui::input::AppRequest;

#[derive(Default)]
struct Line {
    news: VecDeque<News>,
    did: Vec<(GuestId, ActId, Outcome)>,
}

/// What speaks with the programs, which are the tests.
#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Line>>);

impl Door for Fake {
    fn news(&self) -> Vec<News> {
        self.0.borrow_mut().news.drain(..).collect()
    }
    fn did(&self, guest: GuestId, act: ActId, outcome: Outcome) {
        self.0.borrow_mut().did.push((guest, act, outcome));
    }
}

const A: GuestId = GuestId(1);
const B: GuestId = GuestId(2);

struct Browser {
    s: Shell,
    door: Fake,
    next: u32,
    /// What the site was asked, and the cookies that came with it.
    seen: Arc<Mutex<Vec<(String, String)>>>,
    url: String,
    dir: PathBuf,
}

/// A window with one tab on a site of its own, which sets a cookie, and one program that
/// has connected.
fn browser(name: &str) -> Browser {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut all = Vec::new();
            let mut part = [0; 4096];
            while !all.ends_with(b"\r\n\r\n") {
                match s.read(&mut part) {
                    Ok(n) if n > 0 => all.extend_from_slice(&part[..n]),
                    _ => break,
                }
            }
            let head = String::from_utf8_lossy(&all).into_owned();
            let path = head.split(' ').nth(1).unwrap_or("/").to_string();
            let cookie = head.lines().find_map(|l| {
                l.to_lowercase()
                    .starts_with("cookie:")
                    .then(|| l[7..].trim())
            });
            log.lock()
                .unwrap()
                .push((path.clone(), cookie.unwrap_or_default().to_string()));
            let (kind, body) = match path.as_str() {
                "/file" => ("application/zip", "PK"),
                "/two" => ("text/html", "<title>Two</title><p>The second page.</p>"),
                _ => (
                    "text/html",
                    "<title>One</title><h1>Hello</h1><p id=p>You have 3 letters.</p>\
                     <a href='/two'>Go on</a> <a href='/file'>Get it</a>\
                     <input aria-label=Name onkeydown=\"p.textContent='typed'\">\
                     <script>document.cookie='js=1'</script>",
                ),
            };
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nSet-Cookie: who=me\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let dir = std::env::temp_dir().join(format!("px-programs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("files")).unwrap();
    let net = Net::default()
        .with_profile(dir.clone())
        .with_downloads(Some(dir.join("files")));
    let (mut s, _) = common::window(net, &[Target::web(&url)]);
    common::settle(&mut s);
    let door = Fake::default();
    s.let_programs_over(Box::new(door.clone()));
    let mut b = Browser {
        s,
        door,
        next: 0,
        seen,
        url,
        dir,
    };
    b.comes(A, "helper");
    b
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.s.close();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text<const N: usize>(s: &str) -> BoundedStr<N> {
    BoundedStr::new(s.to_string()).unwrap()
}

impl Browser {
    fn news(&mut self, n: News) {
        self.door.0.borrow_mut().news.push_back(n);
        common::poll(&mut self.s);
    }

    fn comes(&mut self, guest: GuestId, name: &str) {
        self.news(News::Came(guest));
        self.news(News::Called(guest, name.into()));
    }

    fn ask(&mut self, guest: GuestId, what: Act) -> ActId {
        self.next += 1;
        let act = ActId(self.next);
        self.news(News::Asks(guest, act, what));
        act
    }

    /// What came of it, once something did.
    fn came_of(&mut self, act: ActId) -> Outcome {
        let since = Instant::now();
        loop {
            let mut all = Vec::new();
            for (_, a, o) in &self.door.0.borrow().did {
                if *a == act {
                    all.push(o.clone());
                }
            }
            match all.last() {
                None => {}
                Some(Outcome::Words { last, .. } | Outcome::Picture { last, .. }) if !last => {}
                Some(o) => return o.clone(),
            }
            assert!(since.elapsed() < Duration::from_secs(30), "nothing came");
            std::thread::sleep(Duration::from_millis(2));
            common::poll(&mut self.s);
        }
    }

    fn question(&self) -> Option<String> {
        let q = self.s.chrome().asking().question()?;
        Some(format!("{} {}", q.ask, q.site))
    }

    fn answer(&mut self, yes: bool) {
        assert!(self.question().is_some(), "nothing is asked");
        self.s.apply(AppRequest::Answer(yes));
    }

    /// Ask for something that needs a yes, and give it.
    fn allowed(&mut self, guest: GuestId, what: Act) -> Outcome {
        let act = self.ask(guest, what);
        self.answer(true);
        self.came_of(act)
    }

    /// Ask for something that needs none.
    fn free(&mut self, guest: GuestId, what: Act) -> Outcome {
        let act = self.ask(guest, what);
        assert_eq!(self.question(), None);
        self.came_of(act)
    }

    fn tab(&self, i: usize) -> TabNo {
        TabNo(self.s.tab_ids()[i].0)
    }

    fn log(&self) -> String {
        let mut all = String::new();
        let dir = self.dir.join(px_brand::CONFIG_DIR).join("programs.log");
        let _ = std::fs::File::open(dir).map(|mut f| f.read_to_string(&mut all));
        all
    }
}

fn words(o: Outcome) -> String {
    match o {
        Outcome::Words { bytes, last: true } => {
            String::from_utf8(bytes.as_slice().to_vec()).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

const REFUSED: Outcome = Outcome::No(No::NotAllowed);

#[test]
fn nothing_is_done_before_the_reader_has_said_so() {
    let mut b = browser("nothing");
    let (here, url) = (b.tab(0), b.url.clone());
    let all = [
        Act::ListTabs,
        Act::Open(text(&url)),
        Act::Read(here),
        Act::Picture(here),
        Act::Go(here, text(&url)),
        Act::Press(here, Spot::Element(1)),
        Act::Run(here, text("1")),
    ];
    let before = b.seen.lock().unwrap().len();
    let acts: Vec<ActId> = all.into_iter().map(|a| b.ask(A, a)).collect();
    for _ in 0..20 {
        common::poll(&mut b.s);
    }
    assert!(b.door.0.borrow().did.is_empty());
    assert_eq!(b.s.tab_ids().len(), 1);
    // One question at a time, in the order that they came, and a no to each.
    let site = url.trim_end_matches('/').to_string();
    for (act, says) in acts.iter().zip([
        "see which pages",
        "open tabs of its own",
        "read this page",
        "pictures of this page",
        "open other addresses",
        "press and type",
        "run this",
    ]) {
        let q = b.question().unwrap();
        assert!(
            q.contains("\u{201c}helper\u{201d}") && q.contains(says),
            "{q}"
        );
        let about_a_page = !says.contains("which") && !says.contains("its own");
        assert_eq!(q.contains(&site), about_a_page, "{q}");
        b.answer(false);
        assert_eq!(b.came_of(*act), REFUSED);
    }
    assert_eq!(b.question(), None);
    assert_eq!(b.seen.lock().unwrap().len(), before);
    // It is not asked again, but for running something.
    assert_eq!(b.free(A, Act::Read(here)), REFUSED);
    let log = b.log();
    assert_eq!(log.lines().count(), 8, "{log}");
    assert!(log.contains("wanted to read") && log.contains("refused by you"));
}

#[test]
fn a_yes_is_for_one_kind_of_thing_and_one_site_and_one_program() {
    let mut b = browser("yes");
    let here = b.tab(0);
    let said = words(b.allowed(A, Act::Read(here)));
    assert!(
        said.contains("heading 1: Hello") && said.contains("You have 3 letters."),
        "{said}"
    );
    assert!(words(b.free(A, Act::Read(here))).contains("Hello"));
    // Not a picture, and not another program.
    let act = b.ask(A, Act::Picture(here));
    assert!(b.question().unwrap().contains("pictures"));
    b.answer(true);
    match b.came_of(act) {
        Outcome::Picture { bytes, .. } => assert!(bytes.as_slice().len() > 100),
        other => panic!("{other:?}"),
    }
    b.comes(B, "");
    b.ask(B, Act::Read(here));
    assert!(b.question().unwrap().starts_with(px_brand::ui::NAMELESS));
    b.news(News::Left(B));
    assert_eq!(b.question(), None, "nobody waits for it any more");
    // On another site it is asked again.
    b.s.apply(AppRequest::Navigate(
        b.url.replace("127.0.0.1", "localhost"),
    ));
    common::settle(&mut b.s);
    b.ask(A, Act::Read(here));
    assert!(b.question().unwrap().contains("localhost"));
    // And when it goes elsewhere while the question is there, the question is another.
    b.s.apply(AppRequest::Navigate(b.url.clone()));
    common::settle(&mut b.s);
    common::poll(&mut b.s);
    assert_eq!(b.question(), None, "what it may read already");
}

#[test]
fn running_something_is_asked_about_each_time() {
    let mut b = browser("run");
    let here = b.tab(0);
    for _ in 0..2 {
        let act = b.ask(A, Act::Run(here, text("document.title + 1")));
        let quote = b.s.chrome().asking().question().unwrap().quote.clone();
        assert_eq!(quote, "document.title + 1");
        b.answer(true);
        assert_eq!(words(b.came_of(act)), "One1");
    }
    assert!(b.log().contains("run a script in"));
}

#[test]
fn a_tab_of_its_own_has_nothing_of_the_readers() {
    let mut b = browser("own");
    let url = b.url.clone();
    // The reader is known there.
    b.s.apply(AppRequest::Reload);
    common::settle(&mut b.s);
    assert!(b.seen.lock().unwrap().last().unwrap().1.contains("who=me"));
    let Outcome::Opened(tab) = b.allowed(A, Act::Open(text(&url))) else {
        panic!("not opened");
    };
    let last = |b: &Browser| b.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(last(&b), ("/".to_string(), String::new()), "no cookies");
    assert_eq!(b.s.active_tab(), 0, "it does not come to the front");
    assert!(b.s.chrome().tabs().tabs()[1].apart);
    // In it there is no more to ask.
    let said = words(b.free(A, Act::Read(tab)));
    assert!(said.contains("[1] link: Go on"), "{said}");
    assert_eq!(b.free(A, Act::Press(tab, Spot::Element(1))), Outcome::Done);
    assert_eq!(last(&b).0, "/two");
    assert!(
        last(&b).1.contains("js=1"),
        "it keeps its own: {:?}",
        last(&b)
    );
    assert!(words(b.free(A, Act::Read(tab))).contains("The second page."));
    // Another one is not asked about, and has the cookies of the first.
    let Outcome::Opened(other) = b.free(A, Act::Open(text(&url))) else {
        panic!("not opened");
    };
    assert!(last(&b).1.contains("who=me"));
    let before = b.s.frame().unwrap();
    assert_eq!(b.free(A, Act::Scroll(other, 50)), Outcome::Done);
    assert!(before.pixels == b.s.frame().unwrap().pixels);
    // Another program has to ask, and so has one that comes back.
    b.comes(B, "other");
    b.ask(B, Act::Read(tab));
    assert!(b.question().unwrap().contains(px_brand::ui::IN_ANOTHER_TAB));
    b.answer(false);
    b.news(News::Left(A));
    b.comes(A, "helper");
    b.ask(A, Act::Read(tab));
    assert!(b.question().is_some());
    b.answer(false);
    // Where it has been is not the reader's history.
    b.s.apply(AppRequest::OpenPlaces(px_ui::places::PlacesTab::History));
    assert_eq!(b.s.chrome().places().view().list.len(), 1);
}

#[test]
fn it_types_where_it_pressed() {
    let mut b = browser("type");
    let Outcome::Opened(tab) = b.allowed(A, Act::Open(text(&b.url.clone()))) else {
        panic!("not opened");
    };
    let said = words(b.free(A, Act::Read(tab)));
    let at = said.lines().find(|l| l.contains("textbox")).unwrap();
    let n = at.trim_start_matches(['[', ' ']).split(']').next().unwrap();
    let field = Spot::Element(n.parse().unwrap());
    assert_eq!(b.free(A, Act::Press(tab, field)), Outcome::Done);
    let typed = Act::Type(tab, text("Ada"), After::Tab);
    assert_eq!(b.free(A, typed), Outcome::Done);
    let said = words(b.free(A, Act::Read(tab)));
    assert!(said.contains("textbox: Name = \"Ada\""), "{said}");
    assert_eq!(
        b.free(A, Act::Press(tab, Spot::Element(99))),
        Outcome::No(No::NoSuchElement)
    );
}

#[test]
fn no_yes_reaches_files_or_what_is_ours_or_saves_anything() {
    let mut b = browser("never");
    let url = b.url.clone();
    let Outcome::Opened(tab) = b.allowed(A, Act::Open(text(&url))) else {
        panic!("not opened");
    };
    for bad in [
        "file:///etc/passwd",
        "/etc/passwd",
        "about:welcome",
        "javascript:alert(1)",
        "data:text/html,x",
        "ftp://a.test/",
        "",
    ] {
        let o = Outcome::No(No::BadAddress);
        assert_eq!(b.free(A, Act::Open(text(bad))), o, "{bad}");
        assert_eq!(b.free(A, Act::Go(tab, text(bad))), o, "{bad}");
    }
    // What the reader has open of that kind is not a place either.
    b.s.open_tab(Location::new_tab().into());
    let ours = b.tab(2);
    for what in [
        Act::Read(ours),
        Act::Picture(ours),
        Act::Run(ours, text("1")),
        Act::Go(ours, text(&url)),
    ] {
        assert_eq!(b.free(A, what), REFUSED);
    }
    let Outcome::Tabs(all) = b.allowed(A, Act::ListTabs) else {
        panic!("no list");
    };
    let all = all.as_slice();
    assert_eq!(all[2].address.as_str(), "");
    assert_eq!((all[0].own, all[1].own), (false, true));
    // A file is not saved, whether it goes there or presses on it.
    let to = format!("{url}file");
    assert_eq!(b.free(A, Act::Go(tab, text(&to))), Outcome::Done);
    b.s.apply(AppRequest::ActivateTab(b.s.tab_ids()[0]));
    let here = b.tab(0);
    words(b.allowed(A, Act::Read(here)));
    assert_eq!(
        b.allowed(A, Act::Press(here, Spot::Element(2))),
        Outcome::Done
    );
    assert_eq!(b.seen.lock().unwrap().last().unwrap().0, "/file");
    assert!(b.s.downloads().is_empty());
    assert_eq!(std::fs::read_dir(b.dir.join("files")).unwrap().count(), 0);
    let gone = Act::Read(TabNo(1234));
    assert_eq!(b.free(A, gone), Outcome::No(No::NoSuchTab));
}

#[test]
fn it_is_shown_and_ends_with_the_switch() {
    let mut b = browser("switch");
    assert_eq!(b.s.chrome().programs(), Some(true));
    let here = b.tab(0);
    b.ask(A, Act::Read(here));
    assert!(b.question().is_some());
    b.s.apply(AppRequest::Set {
        setting: px_ui::settings::Setting::LetPrograms,
        on: false,
    });
    assert_eq!(b.question(), None);
    assert_eq!(b.s.chrome().programs(), None);
    assert_eq!(Rc::strong_count(&b.door.0), 1, "nobody speaks with them");
    // One whose process ends is over too, with all that it was allowed.
    b.s.let_programs_over(Box::new(b.door.clone()));
    b.news(News::Over);
    assert_eq!(b.s.chrome().programs(), None);
}
