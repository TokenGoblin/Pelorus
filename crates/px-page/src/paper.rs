//! A page put on paper (ADR 094): laid out once more for sheets, with what its stylesheets
//! say for print, cut where nothing is cut through, and written as a file that the reader
//! gets as any other that a page makes.
//!
//! It is the page as it is, with what the reader has filled in, or as it was in the middle
//! of a script that had it printed: many pages change themselves for that and back at once.
//! What the reader sees stays as it is.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use px_css::paper::{Margin, Paper};
use px_ipc::page::{FromPage, MAX_SENT_BYTES, ShortText};
use px_layout::geom::{Au, px};
use px_paint::fonts::LayoutFonts;
use px_paint::pdf::{Form, Link};
use px_paint::scene::Place;

use crate::forms::Filling;
use crate::live::Live;
use crate::page::{self, Document, Laid, Use};
use crate::view::View;

/// Letter, for whoever says nothing else: the language of the browser is that of a country
/// where it is what is in the printer (ADR 066).
const USUAL: (i32, i32) = (816, 1056);
/// Half an inch at each edge, which every printer reaches.
const EDGE: i32 = 48;
/// The least and the most that paper is wide and high, in px.
const LEAST: i32 = 48;
const LARGEST: i32 = 96 * 200;
/// Most sheets of one page.
const MOST: usize = 1000;
/// It is laid out twice as large, so that pictures of drawings, gradients and shadows have
/// 192 pixels to the inch.
const ZOOM: u32 = 200;
/// The smallest, for a page that is wider than the paper.
const SMALLEST: u32 = 70;

/// When everything that ends has ended, in seconds.
const LATER: f64 = 1e6;

/// A page that is to be put on paper, and what is filled in there.
pub(crate) type Sight = (Document, Filling);

fn form_of(paper: &Paper) -> Form {
    let usual = (px(USUAL.0), px(USUAL.1));
    let (mut w, mut h) = paper.size.unwrap_or(usual);
    if paper.size.is_none() && paper.lies == Some(true) {
        std::mem::swap(&mut w, &mut h);
    }
    let fits = |v: Au| v.max(px(LEAST)).min(px(LARGEST));
    let (w, h) = (fits(w), fits(h));
    let margin = |m: Option<Margin>, room: Au| {
        let m = match m {
            None => px(EDGE),
            Some(Margin::Long(l)) => l,
            Some(Margin::Part(p)) => w.scale_by(p as f32 / 10_000.0),
        };
        // Something is to be on it.
        m.max(Au(0)).min(room.scale_by(0.45))
    };
    let [t, r, b, l] = paper.margins;
    Form {
        size: (w, h),
        margins: [margin(t, h), margin(r, w), margin(b, h), margin(l, w)],
        zoom: ZOOM,
    }
}

fn whole_px(v: Au) -> u32 {
    u32::try_from(v.0 / 60).unwrap_or(1).max(1)
}

impl Live {
    /// Keep it as it is now, for [`Live::on_paper`].
    pub fn keep_sight(&mut self) {
        if self.sight_kept.is_none() {
            self.sight_kept = self.sight_now();
        }
    }

    fn sight_now(&mut self) -> Option<Sight> {
        let filling = self.controls()?.clone();
        let doc = self.doc.as_ref()?;
        let doc = Document {
            arena: Rc::new(RefCell::new(doc.arena.borrow().clone())),
            quirks: doc.quirks,
            owners: doc.owners.clone(),
            scripting: doc.scripting,
            sheets: doc.sheets.clone(),
        };
        Some((doc, filling))
    }

    /// Its title and the file, or `None` when there is nothing to put on paper or too much.
    fn on_paper(&mut self, sight: Option<Sight>) -> Option<(String, Vec<u8>)> {
        let (doc, filling) = sight.or_else(|| self.sight_now())?;
        let boards = self.boards.shown();
        let lay = |form: &Form| -> Option<Laid> {
            let (w, h) = form.room();
            let size = (whole_px(w), whole_px(h));
            let at = |now, had| {
                let mut copy = doc.copy();
                let mut filling = filling.clone();
                filling.renew(std::mem::take(&mut copy.forms));
                let used = Use {
                    zoom: form.zoom,
                    boards: &boards,
                    paper: true,
                    now: Some(now),
                    played: &self.played,
                    ..Use::default()
                };
                let begin = page::Begin::Copied(copy.into(), None);
                page::lay_out(&doc, begin, filling.forms(), &self.res, size, used, had).ok()
            };
            let laid = at(0.0, None)?;
            let motion = &laid.engine.style.motion;
            if motion.moving().is_empty() && motion.next().is_none() {
                return Some(laid);
            }
            // What comes in with an animation has come.
            at(LATER, Some((None, laid.engine)))
        };
        let mut form = form_of(&Paper::default());
        let mut laid = lay(&form)?;
        let says = form_of(&laid.paper());
        if (says.size, says.margins) != (form.size, form.margins) {
            form = says;
            laid = lay(&form)?;
        }
        // One that is wider than the paper is made smaller, as far as it can still be read.
        let (wide, room) = (laid.wide(), form.room().0);
        if wide > room {
            let zoom = i64::from(form.zoom) * i64::from(room.0) / i64::from(wide.0.max(1));
            form.zoom = u32::try_from(zoom).unwrap_or(SMALLEST).max(SMALLEST);
            laid = lay(&form)?;
        }
        let at = |href: &str| match &self.res.base {
            Some(base) => px_websec::reference::resolve(base, href),
            None => Some(href.to_owned()),
        };
        let title = laid.title.clone();
        let file = laid.file(&form, &filling, &at)?;
        Some((title, file))
    }
}

impl Laid {
    fn paper(&self) -> Paper {
        px_css::paper::paper(&self.kept.arena, &self.kept.root)
    }

    /// How wide what is on it is.
    fn wide(&self) -> Au {
        self.kept.tree.scroll().document().inline
    }

    fn file(
        &self,
        form: &Form,
        filling: &Filling,
        at: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Vec<u8>> {
        let kept = &self.kept;
        let list = self.still(&mut |list, place| {
            if let Place::Control(slot) = place {
                filling.draw(list, slot, false);
            }
        });
        let parts =
            px_layout::paper::sheets(&kept.arena, &kept.root, &kept.tree, form.room().1, MOST);
        let links: Vec<Link> = self
            .links()
            .into_iter()
            .filter_map(|l| {
                let rect = px_paint::Rect {
                    x: px(l.x),
                    y: px(l.y),
                    width: px(l.w),
                    height: px(l.h),
                };
                Some(Link {
                    rect,
                    to: at(&l.href)?,
                })
            })
            .collect();
        let on = (&*parts, &*links);
        px_paint::pdf::write(&self.title, form, &list, on, &LayoutFonts, MAX_SENT_BYTES)
    }
}

impl View {
    /// The reader would have it on paper, or a script of it would have and may.
    pub(crate) fn print(&mut self, asked: bool) {
        let sight = self.live.sight_asked.take().filter(|_| asked);
        if sight.is_none() {
            // Its scripts are told as if they had asked, and get no second answer.
            self.printing = true;
            if self.with_scripts(px_script::Host::print).is_some() {
                self.printing = false;
            }
        }
        let sight = sight.or_else(|| self.live.sight_asked.take());
        let made = catch_unwind(AssertUnwindSafe(|| self.live.on_paper(sight)));
        let page = self.id;
        let (title, file) = match made {
            Ok(Some((title, file))) => (title, file),
            _ => (String::new(), Vec::new()),
        };
        let name = match title.trim() {
            "" => String::new(),
            title => format!("{title}.pdf"),
        };
        if let Some((mut before, bytes)) = crate::files::in_pieces(page, file) {
            self.out.append(&mut before);
            self.out.push(FromPage::Printed {
                page,
                name: ShortText::truncated(name),
                bytes,
            });
        }
    }

    /// A script would have it on paper, as it is kept.
    pub(crate) fn asks_to_print(&mut self) {
        self.live.sight_asked = self.live.sight_kept.take();
        if !self.printing {
            self.out.push(FromPage::Print { page: self.id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_paper(markup: &str) -> Vec<u8> {
        let mut page = Live::default();
        page.doc = Document::read(&format!("<!doctype html>{markup}"), true);
        page.on_paper(None).unwrap().1
    }

    fn sheets(file: &[u8]) -> usize {
        let of = |what: &[u8]| file.windows(what.len()).filter(|w| *w == what).count();
        of(b"/Type /Page\n") + of(b"/Type /Page ") + of(b"/Type /Page/")
    }

    #[test]
    fn what_comes_in_with_an_animation_has_come() {
        // Two files of the same page are the same, so that they can be compared.
        let there = on_paper("<p style='opacity:1;background:#f00'>there");
        assert_eq!(
            there,
            on_paper("<p style='opacity:1;background:#f00'>there")
        );
        let comes = on_paper(
            "<style>@keyframes in { from { background: #0f0 } to { background: #f00 } }\
             p { opacity: 1; animation: in 2s 1s both }</style><p>there",
        );
        assert_eq!(there, comes);
    }

    #[test]
    fn a_page_says_where_a_sheet_ends_and_how_large_it_is() {
        assert_eq!(sheets(&on_paper("<p>one")), 1);
        let three = "<p>one<p style='break-before:page'>two\
            <p style='page-break-before:always'>three";
        assert_eq!(sheets(&on_paper(three)), 3);
        // Nobody sees what is only for the screen, and the other way about.
        let only = "<style>@media print { .s { display: none } } @media screen { \
            .p { display: none } }</style><p class=s>seen";
        assert_eq!(
            on_paper(&format!("{only}<p class=p>printed")),
            on_paper("<p>printed")
        );
    }
}
