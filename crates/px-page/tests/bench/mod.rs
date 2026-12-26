//! A page and somebody who reads it, without a window.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Base, FromPage, Input, Look, Mods, Opening, PageId, Pointer, Raw, Scrolled, Shown, TitleText,
    ToPage, UrlText,
};
use px_page::Host;

pub const PAGE: PageId = PageId(1);
pub const SIZE: (u16, u16) = (100, 100);

pub struct Bench {
    host: Host,
    pub rows: Vec<Vec<u8>>,
    pub title: String,
}

impl Bench {
    pub fn new(source: &str) -> Bench {
        let mut b = Bench {
            host: Host::with(px_page::Ahead::default()),
            rows: vec![Vec::new(); usize::from(SIZE.1)],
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
        // As the window has it, for a page that nobody has been on.
        b.hear(ToPage::Place {
            page: PAGE,
            scrolled: Some(Scrolled::default()),
            fragment: None,
        });
        b.hear(ToPage::Body {
            page: PAGE,
            bytes: Raw::new(source.as_bytes().to_vec()).unwrap(),
            last: true,
        });
        b.settle();
        b
    }

    pub fn hear(&mut self, message: ToPage) {
        let mut out = Vec::new();
        self.host.take(message, &mut out).unwrap();
        self.see(out);
    }

    /// Let the page do what it does by itself, until it has nothing more to do.
    pub fn rest(&mut self) {
        while let Some(wait) = self.host.wakes() {
            std::thread::sleep(wait);
            let mut out = Vec::new();
            self.host.on_time(&mut out);
            self.see(out);
        }
    }

    fn see(&mut self, said: Vec<FromPage>) {
        for m in said {
            match m {
                FromPage::Slid { y, rows, by, .. } => {
                    let (y, n) = (usize::from(y), usize::from(rows));
                    let from = y.checked_add_signed(isize::from(by)).unwrap();
                    let there = self.rows[from..from + n].to_vec();
                    self.rows[y..y + n].clone_from_slice(&there);
                }
                FromPage::Rows { y, pixels, .. } => {
                    let row = usize::from(SIZE.0) * 4;
                    for (i, r) in pixels.as_slice().chunks(row).enumerate() {
                        self.rows[usize::from(y) + i] = r.to_vec();
                    }
                }
                FromPage::Title { title, .. } => self.title = title.as_str().to_owned(),
                _ => {}
            }
        }
    }

    pub fn settle(&mut self) {
        for n in 0..6 {
            self.hear(ToPage::Tick(n));
        }
    }

    pub fn scroll(&mut self, by: i32) {
        self.hear(ToPage::Input {
            page: PAGE,
            input: Input::Wheel((50, 50), (0, by), Mods::default()),
        });
        self.settle();
    }

    pub fn click(&mut self) {
        for kind in [Pointer::Down, Pointer::Up] {
            self.hear(ToPage::Input {
                page: PAGE,
                input: Input::Pointer(kind, (50, 50), Mods::default()),
            });
        }
        self.settle();
    }

    pub fn reds(&self, y: usize) -> [u8; 4] {
        [0, 1, 2, 3].map(|x| self.rows[y][x * 4])
    }
}
