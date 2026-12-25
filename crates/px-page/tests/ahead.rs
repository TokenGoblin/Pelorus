//! A page that is busy is scrolled all the same, and is where it was shown when it is done.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::convert::Infallible;
use std::time::{Duration, Instant};

use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Base, FromPage, Input, Look, Mods, Opening, PageId, Pointer, Raw, Shown, TitleText, ToPage,
    UrlText,
};
use px_page::{Ahead, Host};

const PAGE: PageId = PageId(1);
const SIZE: (u16, u16) = (200, 200);
/// Under the header, on the page, and on the box in it that scrolls.
const ON_PAGE: (i32, i32) = (150, 100);
const ON_BOX: (i32, i32) = (20, 100);

/// The two threads that see to a page, and what the window makes of what they say.
struct Bench {
    ahead: Ahead,
    host: Host,
    rows: Vec<Vec<u8>>,
    drawn: usize,
    /// How many rows came, and how many moved.
    came: (usize, usize),
    title: String,
}

const SOURCE: &str = "<!doctype html><style>body{margin:0;height:3000px;background:linear-gradient(red,blue)}\
    header{position:sticky;top:0;height:20px;background:lime}\
    .box{position:absolute;top:60px;width:80px;height:100px;overflow:auto}\
    .box p{margin:0;height:900px;background:linear-gradient(white,black)}</style>\
    <header></header><div class=box><p></div>";

impl Bench {
    fn new(more: &str) -> Bench {
        let ahead = Ahead::default();
        let mut b = Bench {
            host: Host::with(ahead.clone()),
            ahead,
            rows: vec![Vec::new(); usize::from(SIZE.1)],
            drawn: 0,
            came: (0, 0),
            title: String::new(),
        };
        b.hear(ToPage::Begin {
            generics: Bounded::truncated(Vec::new()),
            others: false,
            command: false,
            seed: 1,
            now_ms: 0,
        });
        b.hear(ToPage::Open {
            page: PAGE,
            opening: Opening {
                shown: Shown::Page,
                content_type: None,
                base: Base::File(UrlText::new("/a.html".into()).unwrap()),
                name: TitleText::truncated(String::new()),
                scripts_of: Some(UrlText::new("http://a.example".into()).unwrap()),
                within: None,
                opened: None,
                leads_on: None,
            },
        });
        b.hear(ToPage::Show {
            page: PAGE,
            look: Some(Look {
                size: SIZE,
                zoom: 100,
                active: true,
            }),
        });
        b.hear(ToPage::Body {
            page: PAGE,
            bytes: Raw::new(format!("{SOURCE}{more}").into_bytes()).unwrap(),
            last: true,
        });
        b.settle();
        assert!(b.drawn > 0, "nothing was painted");
        b
    }

    fn see(&mut self, said: Vec<FromPage>) {
        let row = usize::from(SIZE.0) * 4;
        for m in said {
            match m {
                FromPage::Slid { y, rows, by, .. } => {
                    let (y, n) = (usize::from(y), usize::from(rows));
                    self.came.1 += n;
                    let from = y.checked_add_signed(isize::from(by)).unwrap();
                    let there = self.rows[from..from + n].to_vec();
                    self.rows[y..y + n].clone_from_slice(&there);
                }
                FromPage::Rows { y, pixels, .. } => {
                    self.came.0 += pixels.as_slice().len() / row;
                    for (i, r) in pixels.as_slice().chunks(row).enumerate() {
                        self.rows[usize::from(y) + i] = r.to_vec();
                    }
                }
                FromPage::Drawn { .. } => self.drawn += 1,
                FromPage::Title { title, .. } => self.title = title.as_str().to_owned(),
                _ => {}
            }
        }
    }

    /// The page's process reads this, and the page does it.
    fn hear(&mut self, message: ToPage) {
        let _ = self.ahead.hear(&message);
        self.does(message);
    }

    fn does(&mut self, message: ToPage) {
        let mut out = Vec::new();
        self.host.take(message, &mut out).unwrap();
        self.see(out);
        self.ahead.said();
    }

    fn settle(&mut self) {
        for n in 0..4 {
            self.does(ToPage::Tick(n));
        }
    }

    /// The third thread looks after a while. Returns whether it showed anything.
    fn meanwhile(&mut self) -> bool {
        std::thread::sleep(Duration::from_millis(45));
        let mut said = Vec::new();
        let done = self.ahead.look(|m| {
            said.push(m.clone());
            Ok::<_, Infallible>(())
        });
        assert_eq!(done, Ok(None));
        let any = !said.is_empty();
        self.see(said);
        any
    }
}

fn early(point: (i32, i32), y: i32) -> ToPage {
    ToPage::Ahead {
        page: PAGE,
        point,
        by: (0, y),
    }
}

fn wheel(point: (i32, i32), y: i32) -> ToPage {
    let mods = Mods::default();
    ToPage::Input {
        page: PAGE,
        input: Input::Wheel(point, (0, y), mods),
    }
}

/// What the window shows once the page has done all of this by itself.
fn plainly(turns: &[((i32, i32), i32)]) -> Vec<Vec<u8>> {
    let mut b = Bench::new("");
    for (point, y) in turns {
        b.hear(wheel(*point, *y));
        b.settle();
    }
    b.rows
}

#[test]
fn a_busy_page_is_shown_where_it_will_be() {
    let mut b = Bench::new("");
    let top = b.rows.clone();
    // One in its turn, which the page does not get to, and two that are said ahead.
    let first = wheel(ON_PAGE, 100);
    assert!(b.ahead.hear(&first));
    assert!(b.meanwhile());
    let one = plainly(&[(ON_PAGE, 100)]);
    assert!(b.rows == one && one != top);
    assert!(b.ahead.hear(&early(ON_PAGE, 50)));
    assert!(b.ahead.hear(&early(ON_PAGE, 50)));
    assert!(b.meanwhile());
    let far = plainly(&[(ON_PAGE, 200)]);
    assert!(b.rows == far);
    // Nothing new is nothing to say.
    assert!(!b.meanwhile());
    // The page takes the first, and does not jump back to where that leaves it.
    b.does(first);
    b.settle();
    assert!(b.rows == far);
    // Those that were said ahead come in their turn, as one.
    let rest = wheel(ON_PAGE, 100);
    assert!(!b.ahead.hear(&rest));
    b.does(rest);
    b.settle();
    assert!(b.rows == far);
    assert!(!b.meanwhile());
    // And back up, the page alone.
    b.hear(wheel(ON_PAGE, -500));
    b.settle();
    assert!(b.rows == top);
}

#[test]
fn a_box_scrolls_ahead_and_then_the_page_around_it() {
    let mut b = Bench::new("");
    for y in [300, 700, 80] {
        assert!(b.ahead.hear(&early(ON_BOX, y)));
    }
    assert!(b.meanwhile());
    assert!(b.rows == plainly(&[(ON_BOX, 300), (ON_BOX, 700), (ON_BOX, 80)]));
}

#[test]
fn a_page_that_may_want_the_wheel_is_asked_first() {
    let own = "<script>document.querySelector('.box').addEventListener('wheel',e=>{})</script>";
    let mut b = Bench::new(own);
    let _ = b.ahead.hear(&early(ON_PAGE, 100));
    assert!(!b.meanwhile());
    // One that listens on the whole page only wants to know, unless it says otherwise.
    let knows = "<script>addEventListener('wheel',e=>{e.preventDefault()});\
        document.body.onwheel=e=>{e.preventDefault()}</script>";
    let mut b = Bench::new(knows);
    let _ = b.ahead.hear(&early(ON_PAGE, 100));
    assert!(b.meanwhile());
    let shown = b.rows.clone();
    b.hear(wheel(ON_PAGE, 100));
    b.settle();
    assert!(b.rows == shown);
    let all = "<script>addEventListener('wheel',e=>{},{passive:false})</script>";
    let mut b = Bench::new(all);
    let _ = b.ahead.hear(&early(ON_PAGE, 100));
    assert!(!b.meanwhile());
}

#[test]
fn a_page_that_is_quick_is_left_alone() {
    let mut b = Bench::new("");
    b.hear(wheel(ON_PAGE, 100));
    b.settle();
    let drawn = b.drawn;
    assert!(!b.meanwhile());
    assert_eq!(b.drawn, drawn);
    // One that is gone, or not seen.
    let _ = b.ahead.hear(&early(ON_PAGE, 100));
    b.does(ToPage::Show {
        page: PAGE,
        look: None,
    });
    assert!(!b.meanwhile());
    b.does(ToPage::Close { page: PAGE });
    assert!(!b.ahead.hear(&early(ON_PAGE, 100)));
    assert!(!b.meanwhile());
}

/// Of a page that is scrolled only the rows come that were not there, and what does not move
/// with it. The rest is moved, down or up, and the picture is the same whichever way it came.
#[test]
fn what_only_moved_does_not_come_again() {
    let mut b = Bench::new("<style>.box{display:none}</style>");
    let go = |b: &mut Bench, y: i32| {
        b.came = (0, 0);
        b.hear(wheel(ON_PAGE, y));
        b.settle();
        b.came
    };
    // The header is 20 px high and the bar of the page is beside a few rows.
    let (came, moved) = go(&mut b, 50);
    assert!(came < 130 && moved > 80, "{came} {moved}");
    let down = b.rows.clone();
    go(&mut b, 90);
    let (came, moved) = go(&mut b, -90);
    assert!(came < 170 && moved > 40, "{came} {moved}");
    assert!(b.rows == down);
    // Further than it is high, all of it comes.
    assert_eq!(go(&mut b, 700).1, 0);
    go(&mut b, -700);
    assert!(b.rows == down);
}

/// A button that counts for as long as it is held, on a page that takes long over it.
#[test]
fn a_press_that_is_over_is_heard_of_before_the_page_goes_on() {
    let counts = "<script>var n = 0, t, all = [];\
        function wait(ms) { let s = Date.now(); while (Date.now() - s < ms); }\
        onpointerdown = e => { wait(WAITS); t = setInterval(() => { n++ }, 40) };\
        onpointerup = e => { clearInterval(t); all.push(n); document.title = all }</script>";
    let input = |kind| ToPage::Input {
        page: PAGE,
        input: Input::Pointer(kind, ON_PAGE, Mods::default()),
    };
    for (waits, starts_late) in [("200", false), ("0", true)] {
        // One that is slow and one that is not, whose timer comes due while it is held.
        let source = counts.replace(
            "setInterval",
            if starts_late {
                "setInterval"
            } else {
                "wait(60), setInterval"
            },
        );
        let mut b = Bench::new(&source.replace("WAITS", waits));
        b.does(input(Pointer::Down));
        b.does(ToPage::Tick(9));
        let left = b.host.wakes().unwrap();
        if starts_late {
            assert!(left > Duration::from_millis(20));
        } else {
            assert!(left > Duration::ZERO, "it does not wait for more");
        }
        b.does(input(Pointer::Up));
        b.does(ToPage::Tick(10));
        assert_eq!(b.title, "0", "{waits}");
        // Held for long, it does count.
        b.does(input(Pointer::Down));
        b.does(ToPage::Tick(11));
        let since = Instant::now();
        while since.elapsed() < Duration::from_millis(300) {
            std::thread::sleep(b.host.wakes().unwrap_or_default());
            let mut out = Vec::new();
            b.host.on_time(&mut out);
            b.see(out);
        }
        b.does(input(Pointer::Up));
        b.does(ToPage::Tick(12));
        let (_, n) = b.title.split_once(',').unwrap();
        assert!(n.parse::<u32>().unwrap() > 2, "{}", b.title);
    }
}
