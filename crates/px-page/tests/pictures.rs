//! A page that goes on for ever keeps only the pictures it needs (ADR 096).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Base, FromPage, Input, Look, Mods, Opening, PageId, Pointer, Raw, Shown, TitleText, ToPage,
    UrlText,
};
use px_page::Host;

const PAGE: PageId = PageId(1);
const SIZE: (u16, u16) = (100, 100);

struct Bench {
    host: Host,
    rows: Vec<Vec<u8>>,
    title: String,
}

impl Bench {
    fn new(source: &str) -> Bench {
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
            bytes: Raw::new(source.as_bytes().to_vec()).unwrap(),
            last: true,
        });
        b.settle();
        b
    }

    fn hear(&mut self, message: ToPage) {
        let mut out = Vec::new();
        self.host.take(message, &mut out).unwrap();
        for m in out {
            match m {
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

    fn settle(&mut self) {
        for n in 0..6 {
            self.hear(ToPage::Tick(n));
        }
    }

    fn scroll(&mut self, by: i32) {
        self.hear(ToPage::Input {
            page: PAGE,
            input: Input::Wheel((50, 50), (0, by), Mods::default()),
        });
        self.settle();
    }

    fn click(&mut self) {
        for kind in [Pointer::Down, Pointer::Up] {
            self.hear(ToPage::Input {
                page: PAGE,
                input: Input::Pointer(kind, (50, 50), Mods::default()),
            });
        }
        self.settle();
    }

    fn reds(&self, y: usize) -> [u8; 4] {
        [0, 1, 2, 3].map(|x| self.rows[y][x * 4])
    }
}

#[test]
fn a_page_can_have_any_number_of_pictures_one_after_the_other() {
    // More than twice as many as it may have at once.
    let mut b = Bench::new(
        "<!doctype html><title></title><body><img id=i><script>let n = 0;\
         i.onload = () => { if (i.naturalWidth !== 1 + n % 7) document.title = 'wrong ' + n;\
           if (++n < 4500) go(); else document.title += 'done'; };\
         i.onerror = () => { document.title = 'none ' + n };\
         const go = () => { i.src = 'data:image/svg+xml;n=' + n + \
           ',<svg xmlns=\"http://www.w3.org/2000/svg\" height=\"1\" width=\"' + (1 + n % 7) + \
           '\"/>' };\
         go();</script>",
    );
    for _ in 0..3000 {
        if !b.title.is_empty() {
            break;
        }
        b.settle();
    }
    assert_eq!(b.title, "done");
}

#[test]
fn pictures_far_away_are_kept_small_and_come_again() {
    let mut b = Bench::new(
        "<!doctype html><title></title><style>* { margin: 0 } img { display: block }</style>\
         <body><script>const c = document.createElement('canvas'), x = c.getContext('2d');\
         c.width = c.height = 2048; x.fillStyle = 'white'; x.fillRect(0, 0, 2048, 2048);\
         x.fillStyle = 'black'; for (let i = 0; i < 2048; i += 4) x.fillRect(i, 0, 2, 2048);\
         const bytes = c.toDataURL().split(',')[1]; const all = [];\
         for (let i = 0; i < 18; i++) { const p = new Image(); all.push(p); let told = 0;\
           p.onload = () => { if (told++) document.title = 'twice' };\
           p.src = 'data:image/png;n=' + i + ';base64,' + bytes; document.body.append(p) }\
         const s = document.createElement('canvas').getContext('2d');\
         onclick = () => { document.title = all.map(p => { s.drawImage(p, 0, 0, 2048, 2048);\
           const r = s.getImageData(8, 9, 1, 1).data[0]; return r > 9 ? 's' : 'l' }).join('') };\
         </script>",
    );
    const SHARP: [u8; 4] = [0, 0, 255, 255];
    assert_eq!((b.reds(0), b.title.as_str()), (SHARP, ""));
    b.scroll(100_000);
    assert_eq!((b.reds(99), b.title.as_str()), (SHARP, ""));
    b.scroll(-100_000);
    assert_eq!((b.reds(0), b.title.as_str()), (SHARP, ""));
    // What a script sees of them shows which are here in full: those around the reader.
    b.click();
    assert_eq!(b.title, "lssssssssssssssssl");
}

#[test]
fn a_picture_that_a_script_puts_in_comes_before_the_page_is_whole() {
    let b = Bench::new(
        "<!doctype html><title></title><body><script>\
         const log = x => { document.title += x }; onload = () => log('whole');\
         const u = 'data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"5\" \
           height=\"5\"/>';\
         for (const n of 'ab') { const p = new Image(); p.onload = () => log(n + p.width);\
           p.src = u; document.body.append(p) }</script>",
    );
    assert_eq!(b.title, "a5b5whole");
}
