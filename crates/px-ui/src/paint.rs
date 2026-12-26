//! Chrome to display list.
//!
//! [`paint`] appends the window's contents (everything inside the window outline)
//! to a [`DisplayList`]; [`paint_preview`] adds the backdrop and the soft shadow
//! around it, which is what the render baselines and the mockups show. Only
//! `FillRect`, `PushClip`, `PopClip` and `GlyphRun` come out, so the list
//! rasterizes identically on every platform with the integer software
//! rasterizer.
//!
//! **Scale.** Layout is in logical pixels; the painter multiplies by the
//! chrome's [`Scale`] (1.25 or 2, say) and draws in physical pixels, `origin`
//! included. Shape sizes, stroke widths, radii, font sizes and baselines are all
//! computed at the physical size, so 2x is not a blown-up 1x: a 1 px hairline is
//! 2 device pixels, text is shaped at 26 px and its baseline is placed from the
//! 26 px metrics.
//!
//! No page-controlled pixel is drawn: tab titles are sanitised text, and a
//! favicon is never fetched or shown (the dot is the chrome's own).

use px_brand::palette::Rgb;
use px_layout::geom::px;
use px_paint::{Color, DisplayList, Item, Rect as PaintRect};

use crate::address::{Emphasis, UrlDisplay};
use crate::asking::AskingPart;
use crate::chrome::{Chrome, ControlDots, Stop};
use crate::downloads::{DownloadAct, DownloadPart, DownloadState};
use crate::edit::TextEdit;
use crate::find::FindPart;
use crate::geom::{Point, Rect, Scale, Size};
use crate::layout::{self as lay, Layout};
use crate::marking::{MarkLayout, MarkPart, Marking};
use crate::menu::{Menu, MenuItem};
use crate::picker::PickerPart;
use crate::places::{PlacesPart, PlacesTab};
use crate::saying::SayingPart;
use crate::settings::{SettingPart, Settings, SettingsLayout};
use crate::shape::{self, Circle, Path, SUB, Squircle, color, fill};
use crate::tabs::Hover;
use crate::text::{self, AU_PER_PX, TextShaper};
use crate::theme::{Colors, Theme};
use crate::toolbar::ToolButton;

mod icons;

/// Takes logical coordinates, draws physical ones.
struct Painter<'a> {
    list: &'a mut DisplayList,
    /// Physical pixels.
    origin: Point,
    s: Scale,
    /// The window in logical and in physical pixels, which the edges of what fills it go by.
    size: (Size, Size),
    c: Colors,
    shaper: &'a dyn TextShaper,
}

impl Painter<'_> {
    /// A logical rectangle in physical pixels, origin applied.
    fn at(&self, r: Rect) -> Rect {
        let at = self.s.rect(r);
        let (whole, frame) = self.size;
        let ends = |v: i32, whole: i32, end: i32, is: i32| if v == whole { is } else { end };
        let right = ends(r.right(), whole.w, at.right(), frame.w);
        let bottom = ends(r.bottom(), whole.h, at.bottom(), frame.h);
        // A line is as thick wherever it is.
        let thick = |logical: i32, there: i32| {
            if logical == 1 { self.s.line(1) } else { there }
        };
        Rect::new(
            at.x + self.origin.x,
            at.y + self.origin.y,
            thick(r.w, right - at.x),
            thick(r.h, bottom - at.y),
        )
    }

    fn squircle(&mut self, r: Rect, radius: i32, col: Color) {
        let sq = Squircle::new(self.at(r), radius * self.s);
        fill(self.list, &sq, col);
    }

    fn rect(&mut self, r: Rect, col: Color) {
        let r = self.at(r);
        self.rect_px(r, col);
    }

    /// A rectangle already in physical pixels.
    fn rect_px(&mut self, r: Rect, col: Color) {
        if r.is_empty() {
            return;
        }
        self.list.push(Item::FillRect {
            rect: PaintRect {
                x: px(r.x),
                y: px(r.y),
                width: px(r.w),
                height: px(r.h),
            },
            color: col,
        });
    }

    fn stroke(&mut self, r: Rect, radius: i32, width: i32, col: Color) {
        let st = Squircle::new(self.at(r), radius * self.s).stroke(self.s.line(width));
        fill(self.list, &st, col);
    }

    /// Centre and radius in 1/8 logical px.
    fn circle(&mut self, cx8: i32, cy8: i32, r8: i32, col: Color) {
        let c = Circle::disc(
            cx8 * self.s + self.origin.x * SUB,
            cy8 * self.s + self.origin.y * SUB,
            r8 * self.s,
        );
        fill(self.list, &c, col);
    }

    fn ring(&mut self, cx8: i32, cy8: i32, r8: i32, thick8: i32, col: Color) {
        let c = Circle::ring(
            cx8 * self.s + self.origin.x * SUB,
            cy8 * self.s + self.origin.y * SUB,
            r8 * self.s,
            thick8 * self.s,
        );
        fill(self.list, &c, col);
    }

    /// Polyline with points in 1/8 logical px relative to `(cx8, cy8)`.
    fn path(&mut self, cx8: i32, cy8: i32, pts: &[(i32, i32)], half8: i32, col: Color) {
        let ox = cx8 * self.s + self.origin.x * SUB;
        let oy = cy8 * self.s + self.origin.y * SUB;
        let abs: Vec<(i32, i32)> = pts
            .iter()
            .map(|&(x, y)| (ox + x * self.s, oy + y * self.s))
            .collect();
        fill(self.list, &Path::polyline(&abs, half8 * self.s), col);
    }

    /// Draw `s` at logical `x`, centred in `band`, at logical `size`. Returns
    /// the advance in logical pixels, rounded up.
    fn text(&mut self, s: &str, size: i32, x: i32, band: Rect, col: Color) -> i32 {
        let shaped = self.shaper.shape(s, size * self.s);
        let base = text::baseline_in(self.shaper, size * self.s, band.y * self.s, band.h * self.s);
        text::push(
            self.list,
            &shaped,
            x * self.s + self.origin.x,
            base + self.origin.y,
            col,
        );
        (shaped.width + AU_PER_PX * self.s - 1) / (AU_PER_PX * self.s)
    }

    /// Where `text` at logical `size` has its baseline, physical, origin applied.
    #[cfg(test)]
    fn baseline(&self, size: i32, band: Rect) -> i32 {
        text::baseline_in(self.shaper, size * self.s, band.y * self.s, band.h * self.s)
            + self.origin.y
    }

    fn clip(&mut self, r: Rect) {
        let r = self.at(r);
        self.list.push(Item::PushClip {
            rect: PaintRect {
                x: px(r.x),
                y: px(r.y),
                width: px(r.w),
                height: px(r.h),
            },
        });
    }

    fn pop(&mut self) {
        self.list.push(Item::PopClip);
    }
}

fn rgb(c: Rgb, a: u8) -> Color {
    color(c, a)
}

/// Paint the window's contents. See the module docs.
pub fn paint(
    chrome: &Chrome,
    shaper: &dyn TextShaper,
    theme: Theme,
    origin: Point,
    list: &mut DisplayList,
) {
    let layout = chrome.layout();
    let mut p = Painter {
        list,
        origin,
        s: chrome.scale(),
        size: (chrome.size(), chrome.physical_size()),
        c: theme.colors(),
        shaper,
    };
    let s = p.c.surfaces;
    let win = Rect::new(0, 0, layout.size.w, layout.size.h);
    let r = chrome.config().window_radius;
    let rp = r * p.s;

    // Surfaces: window body, then the three bands with the window's corners.
    p.squircle(win, r, rgb(s.window, 255));
    let strip = Squircle::with_radii(p.at(layout.strip), [rp, rp, 0, 0]);
    fill(p.list, &strip, rgb(s.bar, 255));
    p.rect(layout.toolbar, rgb(s.bar, 255));
    let page = Squircle::with_radii(p.at(layout.page), [0, 0, rp, rp]);
    fill(p.list, &page, rgb(s.page, 255));
    if layout.strip.is_empty() {
        return;
    }
    p.rect(
        Rect::new(0, lay::CHROME_H - 1, layout.size.w, 1),
        rgb(s.hairline, 255),
    );

    paint_controls(&mut p, chrome, &layout);
    paint_tabs(&mut p, chrome, &layout);
    paint_toolbar(&mut p, chrome, &layout);
    paint_address(&mut p, chrome, &layout);
    paint_focus(&mut p, chrome, &layout);

    // The one hairline round the window.
    p.stroke(win, r, 1, rgb(s.hairline, 255));
}

/// Paint what is over the page: the find bar, the downloads, bookmarks and history, what is offered for
/// an address, the settings and the menu. A list of its own, because
/// the page is drawn between the chrome and these.
pub fn paint_panels(
    chrome: &Chrome,
    shaper: &dyn TextShaper,
    theme: Theme,
    origin: Point,
    list: &mut DisplayList,
) {
    let mut p = Painter {
        list,
        origin,
        s: chrome.scale(),
        size: (chrome.size(), chrome.physical_size()),
        c: theme.colors(),
        shaper,
    };
    if let Some(shown) = chrome.leads() {
        paint_leads(&mut p, chrome, shown);
    }
    if chrome.find().is_open() {
        paint_find(&mut p, chrome);
    }
    if chrome.downloads().is_open() {
        paint_downloads(&mut p, chrome);
    }
    if chrome.picker().is_open() {
        paint_picker(&mut p, chrome);
    }
    if chrome.places().is_open() {
        paint_places(&mut p, chrome);
    }
    if !chrome.offers().list().is_empty() {
        paint_offers(&mut p, chrome);
    }
    if let Some(l) = chrome.settings().layout() {
        paint_settings(&mut p, chrome.settings(), l);
    }
    if chrome.saying().is_open() {
        paint_saying(&mut p, chrome);
    }
    if chrome.asking().is_open() {
        paint_question(&mut p, chrome);
    }
    if let Some(menu) = chrome.menu() {
        paint_menu(&mut p, menu);
    }
}

fn paint_panel(p: &mut Painter, r: Rect) {
    let c = p.c;
    let (at, k) = (p.at(r), p.s);
    let peak = u32::from(c.surfaces.shadow_alpha);
    let radius = lay::PANEL_RADIUS * k;
    shape::shadow(p.list, at, radius, 6 * k, 20 * k, (peak / 2) as u8);
    p.squircle(r, lay::PANEL_RADIUS, rgb(c.surfaces.raised, 255));
    p.stroke(r, lay::PANEL_RADIUS, 1, rgb(c.surfaces.hairline, 255));
}

/// What is typed in a panel's field, with `inset` above and under the caret.
fn paint_edit(
    p: &mut Painter,
    edit: &TextEdit,
    field: Rect,
    inset: i32,
    focused: bool,
    hint: &str,
) {
    let (c, k) = (p.c, p.s);
    let size = lay::TEXT_CHROME;
    let (visible, caret) = edit.visible_text();
    let shaped = p.shaper.shape(&visible, size * k);
    let x_of = |i: usize| shaped.x_at(i) / AU_PER_PX;
    // The end that is typed at stays in view.
    let over = (x_of(caret) + 2 * k - field.w * k).max(0);
    let left = field.x * k + p.origin.x - over;
    let (iy, ih) = (
        (field.y + inset) * k + p.origin.y,
        (field.h - 2 * inset) * k,
    );
    p.clip(Rect::new(field.x - 1, field.y, field.w + 2, field.h));
    if focused
        && edit.preedit_range().is_none()
        && let Some((a, b)) = edit.selection()
    {
        let r = Rect::new(left + x_of(a), iy, x_of(b) - x_of(a), ih);
        fill(p.list, &Squircle::new(r, 4 * k), rgb(c.blue, 90));
    }
    if visible.is_empty() {
        p.text(hint, size, field.x, field, rgb(c.muted, 255));
    } else {
        let base = text::baseline_in(p.shaper, size * k, field.y * k, field.h * k);
        text::push(p.list, &shaped, left, base + p.origin.y, rgb(c.text, 255));
    }
    if let Some((a, b)) = edit.preedit_range() {
        let r = Rect::new(
            left + x_of(a),
            iy + ih - k.line(1),
            x_of(b) - x_of(a),
            k.line(1),
        );
        p.rect_px(r, rgb(c.text, 255));
    }
    if focused && edit.selection().is_none() {
        p.rect_px(
            Rect::new(left + x_of(caret), iy, k.line(1), ih),
            rgb(c.text, 255),
        );
    }
    p.pop();
}

fn paint_find(p: &mut Painter, chrome: &Chrome) {
    let (c, k) = (p.c, p.s);
    let find = chrome.find();
    let l = find.layout(chrome.page_rect());
    paint_panel(p, l.panel);
    if find.is_focused() {
        p.stroke(l.panel, lay::PANEL_RADIUS, 2, rgb(c.blue, 255));
    }
    let hint = px_brand::ui::FIND;
    paint_edit(p, find.edit(), l.field, 12, find.is_focused(), hint);
    if let Some(f) = find.found() {
        let words = match f {
            crate::find::Found { of: 0, .. } => px_brand::ui::NOT_FOUND.to_string(),
            f => format!("{} / {}{}", f.at, f.of, if f.more { "+" } else { "" }),
        };
        let w = p.shaper.shape(&words, 12 * k).width / (AU_PER_PX * k);
        let col = rgb(if f.of == 0 { c.red } else { c.muted }, 255);
        p.text(&words, 12, l.count.right() - w - 4, l.count, col);
    }
    let any = find.found().is_some_and(|f| f.of > 0);
    for (part, r) in [
        (FindPart::Previous, l.previous),
        (FindPart::Next, l.next),
        (FindPart::Close, l.close),
    ] {
        let live = any || part == FindPart::Close;
        if live && find.hover() == Some(part) {
            p.squircle(r, 9, rgb(c.surfaces.hairline, 255));
        }
        let col = if live {
            rgb(c.text, 255)
        } else {
            rgb(c.muted, 90)
        };
        match part {
            FindPart::Previous => icons::up(p, r, col),
            FindPart::Next => icons::down(p, r, col),
            _ => icons::close(p, r, col),
        }
    }
}

fn paint_settings(p: &mut Painter, s: &Settings, l: &SettingsLayout) {
    let c = p.c;
    paint_panel(p, l.panel);
    let size = lay::TEXT_CHROME;
    p.text(
        px_brand::ui::SETTINGS,
        size,
        l.title.x,
        l.title,
        rgb(c.muted, 255),
    );
    if s.hover() == Some(SettingPart::Close) {
        p.squircle(l.close, 9, rgb(c.surfaces.hairline, 255));
    }
    if s.focus() == Some(SettingPart::Close) {
        p.stroke(l.close, 9, 2, rgb(c.blue, 255));
    }
    icons::close(p, l.close, rgb(c.text, 255));
    if let Some(r) = l.thumb {
        p.squircle(r, 1, rgb(c.muted, 150));
        p.clip(l.view.inset(-6).intersect(l.panel));
    }
    for r in &l.rows {
        let Some(row) = s.rows().get(r.index) else {
            continue;
        };
        let faint = if row.enabled { 255 } else { 110 };
        p.text(&row.label, size, r.label.x, r.label, rgb(c.text, faint));
        let word = if row.on {
            px_brand::ui::ON
        } else {
            px_brand::ui::OFF
        };
        p.text(
            word,
            crate::settings::TEXT_ABOUT,
            r.state.x,
            r.state,
            rgb(c.muted, faint),
        );
        // The knob is on the right and the track filled when it is on.
        let radius = r.switch.h / 2;
        let (track, knob) = if row.on {
            (rgb(c.blue, faint), c.surfaces.raised)
        } else {
            (rgb(c.surfaces.hairline, 255), c.muted)
        };
        p.squircle(r.switch, radius, track);
        let d = r.switch.h - 6;
        let x = if row.on {
            r.switch.right() - 3 - d
        } else {
            r.switch.x + 3
        };
        p.squircle(Rect::new(x, r.switch.y + 3, d, d), d / 2, rgb(knob, faint));
        if s.focus() == Some(SettingPart::Switch(row.setting)) {
            p.stroke(r.switch.inset(-3), radius + 3, 2, rgb(c.blue, 255));
        }
        let about = crate::settings::TEXT_ABOUT;
        for (at, line) in &r.about {
            p.text(line, about, at.x, *at, rgb(c.muted, 255));
        }
        for (at, line) in &r.trouble {
            p.text(line, about, at.x, *at, rgb(c.amber, 255));
        }
        if let (Some(at), Some((words, _))) = (r.copy, &row.copy) {
            let part = Some(SettingPart::Copy(row.setting));
            let deep = if s.hover() == part { 255 } else { 130 };
            p.squircle(at, 8, rgb(c.surfaces.hairline, deep));
            if s.focus() == part {
                p.stroke(at, 8, 2, rgb(c.blue, 255));
            }
            p.text(words, about, at.x + 12, at, rgb(c.text, 255));
        }
    }
    if l.thumb.is_some() {
        p.pop();
    }
}

fn paint_downloads(p: &mut Painter, chrome: &Chrome) {
    let (c, k) = (p.c, p.s);
    let d = chrome.downloads();
    let l = d.layout(chrome.page_rect());
    paint_panel(p, l.panel);
    let size = lay::TEXT_CHROME;
    p.text(
        px_brand::ui::DOWNLOADS,
        size,
        l.title.x,
        l.title,
        rgb(c.muted, 255),
    );
    let under = |p: &mut Painter, r: Rect, part: DownloadPart| {
        if d.hover() == Some(part) {
            p.squircle(r, 9, rgb(c.surfaces.hairline, 255));
        }
        if d.focus() == Some(part) {
            p.stroke(r, 9, 2, rgb(c.blue, 255));
        }
    };
    under(p, l.close, DownloadPart::Close);
    icons::close(p, l.close, rgb(c.text, 255));
    if l.rows.is_empty() {
        p.text(
            px_brand::ui::NO_DOWNLOADS,
            size,
            l.empty.x,
            l.empty,
            rgb(c.text, 255),
        );
    }
    for r in &l.rows {
        let Some(row) = d.rows().get(r.index) else {
            continue;
        };
        let name = text::fit_middle(p.shaper, &row.name, size * k, r.name.w * k);
        p.text(&name, size, r.name.x, r.name, rgb(c.text, 255));
        let words = text::fit(p.shaper, &row.words, 12 * k, r.words.w * k);
        let col = match row.state {
            DownloadState::Failed => c.red,
            DownloadState::Asking => c.amber,
            _ => c.muted,
        };
        p.text(&words, 12, r.words.x, r.words, rgb(col, 255));
        if let DownloadState::Running(done) = row.state {
            p.squircle(r.bar, 1, rgb(c.surfaces.hairline, 255));
            if let Some(n) = done {
                let w = r.bar.w * i32::from(n.min(1000)) / 1000;
                p.squircle(Rect { w, ..r.bar }, 1, rgb(c.blue, 255));
            }
        }
        for (at, act) in &r.acts {
            let words = match act {
                DownloadAct::Keep => px_brand::ui::KEEP,
                DownloadAct::Discard => px_brand::ui::DISCARD,
                DownloadAct::Open => px_brand::ui::OPEN_FILE,
                DownloadAct::Folder => px_brand::ui::SHOW_IN_FOLDER,
                DownloadAct::Stop | DownloadAct::Remove => {
                    under(p, *at, DownloadPart::Act(row.id, *act));
                    icons::close(p, *at, rgb(c.muted, 255));
                    continue;
                }
            };
            p.squircle(*at, 9, rgb(c.surfaces.hairline, 130));
            under(p, *at, DownloadPart::Act(row.id, *act));
            let w = p.shaper.shape(words, size * k).width / (AU_PER_PX * k);
            p.text(words, size, at.x + (at.w - w) / 2, *at, rgb(c.text, 255));
        }
    }
}

fn paint_places(p: &mut Painter, chrome: &Chrome) {
    let (c, k) = (p.c, p.s);
    let places = chrome.places();
    let l = places.layout(chrome.page_rect());
    paint_panel(p, l.panel);
    let size = lay::TEXT_CHROME;
    let small = crate::places::TEXT_SMALL;
    let under = |p: &mut Painter, r: Rect, part: PlacesPart| {
        if places.hover() == Some(part) {
            p.squircle(r, 9, rgb(c.surfaces.hairline, 255));
        }
        if places.focus() == Some(part) {
            p.stroke(r, 9, 2, rgb(c.blue, 255));
        }
    };
    for (r, tab) in l.tabs {
        let here = places.view().tab == tab;
        under(p, r, PlacesPart::Tab(tab));
        let words = match tab {
            PlacesTab::Bookmarks => px_brand::ui::BOOKMARKS,
            PlacesTab::History => px_brand::ui::HISTORY,
        };
        let w = p.shaper.shape(words, size * k).width / (AU_PER_PX * k);
        let x = r.x + (r.w - w) / 2;
        p.text(
            words,
            size,
            x,
            r,
            rgb(if here { c.text } else { c.muted }, 255),
        );
        if here {
            // Not by color alone.
            let line = Rect::new(x, r.bottom() - 4, w, 2);
            p.squircle(line, 1, rgb(c.blue, 255));
        }
    }
    under(p, l.close, PlacesPart::Close);
    icons::close(p, l.close, rgb(c.text, 255));
    for (at, line) in &l.about {
        p.text(line, small, at.x, *at, rgb(c.muted, 255));
    }
    for (at, head) in &l.heads {
        let words = text::fit(p.shaper, head.words(), small * k, at.w * k);
        p.text(&words, small, at.x, *at, rgb(c.muted, 255));
    }
    if let (Some(at), Some(form)) = (&l.form, places.form()) {
        paint_marking(p, chrome, at, form);
    }
    for r in &l.rows {
        let Some(place) = places.view().list.get(r.index) else {
            continue;
        };
        let (go, forget) = (PlacesPart::Go(r.index), PlacesPart::Forget(r.index));
        let change = PlacesPart::Change(r.index);
        let on = |part| places.hover() == Some(part) || places.focus() == Some(part);
        if places.hover() == Some(forget) || places.hover() == Some(change) {
            p.squircle(r.row, 9, rgb(c.surfaces.hairline, 255));
        }
        under(p, r.row, go);
        let title = text::fit(p.shaper, place.name(), size * k, r.title.w * k);
        p.text(&title, size, r.title.x, r.title, rgb(c.text, 255));
        let url = text::fit_address(p.shaper, shown(&place.url), small * k, r.address.w * k);
        p.text(&url, small, r.address.x, r.address, rgb(c.muted, 255));
        if on(go) || on(change) || on(forget) {
            if !r.change.is_empty() {
                if places.focus() == Some(change) {
                    p.stroke(r.change, 9, 2, rgb(c.blue, 255));
                }
                icons::pencil(p, r.change, rgb(c.muted, 255));
            }
            if places.focus() == Some(forget) {
                p.stroke(r.forget, 9, 2, rgb(c.blue, 255));
            }
            icons::close(p, r.forget, rgb(c.muted, 255));
        }
    }
    for (at, act) in l.foot {
        p.squircle(at, 9, rgb(c.surfaces.hairline, 130));
        under(p, at, PlacesPart::Foot(act));
        let words = act.words();
        let w = p.shaper.shape(words, size * k).width / (AU_PER_PX * k);
        p.text(words, size, at.x + (at.w - w) / 2, at, rgb(c.text, 255));
    }
}

/// The form in which a bookmark is changed (ADR 116).
fn paint_marking(p: &mut Painter, chrome: &Chrome, l: &MarkLayout, form: &Marking) {
    use px_brand::ui;
    let (c, k) = (p.c, p.s);
    let (size, small) = (lay::TEXT_CHROME, crate::places::TEXT_SMALL);
    let (text, muted) = (rgb(c.text, 255), rgb(c.muted, 255));
    let places = chrome.places();
    let is_on = |part| places.hover() == Some(PlacesPart::Mark(part));
    for (label, words, field, part) in [
        (l.name_label, ui::BOOKMARK_NAME, l.name, MarkPart::Name),
        (
            l.folder_label,
            ui::BOOKMARK_FOLDER,
            l.folder,
            MarkPart::Folder,
        ),
    ] {
        p.text(words, small, label.x, label, muted);
        let focused = form.focus() == part;
        p.squircle(field, 9, rgb(c.surfaces.hairline, 80));
        let (wide, ring) = if focused {
            (2, rgb(c.blue, 255))
        } else {
            (1, rgb(c.surfaces.hairline, 255))
        };
        p.stroke(field, 9, wide, ring);
        if let Some(edit) = form.field(part) {
            let inner = Rect::new(field.x + 10, field.y, field.w - 20, field.h);
            paint_edit(p, edit, inner, 8, focused, "");
        }
    }
    let known = l.known.iter().map(|(r, i)| {
        let name = form.known(*i).unwrap_or_default();
        (*r, MarkPart::Known(*i), name, small)
    });
    let buttons = [
        (l.cancel, MarkPart::Cancel, ui::CANCEL, size),
        (l.save, MarkPart::Save, ui::SAVE, size),
    ];
    for (r, part, words, size) in known.chain(buttons) {
        let deep = if is_on(part) { 255 } else { 150 };
        p.squircle(r, 9, rgb(c.surfaces.hairline, deep));
        if form.focus() == part {
            p.stroke(r, 9, 2, rgb(c.blue, 255));
        }
        let words = text::fit(p.shaper, words, size * k, (r.w - 12) * k);
        let w = p.shaper.shape(&words, size * k).width / (AU_PER_PX * k);
        p.text(&words, size, r.x + (r.w - w) / 2, r, text);
    }
}

fn paint_picker(p: &mut Painter, chrome: &Chrome) {
    let (c, k) = (p.c, p.s);
    let picker = chrome.picker();
    let view = picker.view();
    let l = picker.layout(chrome.page_rect());
    paint_panel(p, l.panel);
    let size = lay::TEXT_CHROME;
    let small = crate::picker::TEXT_SMALL;
    let (text, muted) = (rgb(c.text, 255), rgb(c.muted, 255));
    let under = |p: &mut Painter, r: Rect, part: PickerPart| {
        if picker.hover() == Some(part) {
            p.squircle(r, 9, rgb(c.surfaces.hairline, 255));
        }
        if picker.focus() == Some(part) {
            p.stroke(r, 9, 2, rgb(c.blue, 255));
        }
    };
    let wide = |p: &Painter, s: &str| p.shaper.shape(s, size * k).width / (AU_PER_PX * k);
    let title = text::fit(p.shaper, &view.title, size * k, l.title.w * k);
    p.text(&title, size, l.title.x, l.title, text);
    under(p, l.close, PickerPart::Close);
    icons::close(p, l.close, text);
    for (at, line) in &l.about {
        p.text(line, small, at.x, *at, muted);
    }
    if view.has_above {
        p.squircle(l.above, 9, rgb(c.surfaces.hairline, 130));
        under(p, l.above, PickerPart::Above);
        let words = px_brand::ui::FOLDER_ABOVE;
        let x = l.above.x + (l.above.w - wide(p, words)) / 2;
        p.text(words, size, x, l.above, text);
    }
    let folder = text::fit(p.shaper, &view.folder, size * k, l.folder.w * k);
    p.text(&folder, size, l.folder.x, l.folder, muted);
    for r in &l.rows {
        let Some(item) = view.list.get(r.index) else {
            continue;
        };
        let part = PickerPart::Row(r.index);
        let is_picked = picker.is_picked(r.index);
        if is_picked {
            p.squircle(r.row, 9, rgb(c.blue, 36));
        }
        under(p, r.row, part);
        if item.is_folder {
            // A folder: a box with a tab.
            let m = r.mark;
            p.squircle(Rect::new(m.x + 1, m.y + 1, 7, 6), 2, muted);
            p.squircle(Rect::new(m.x + 1, m.y + 3, 14, 11), 2, muted);
        } else {
            let on = if is_picked { rgb(c.blue, 255) } else { muted };
            p.stroke(r.mark, 5, 1, on);
            if is_picked {
                let (x, y) = ((r.mark.x + 8) * SUB, (r.mark.y + 8) * SUB);
                p.path(x, y, &[(-32, 0), (-8, 24), (32, -24)], 7, on);
            }
        }
        let name = text::fit(p.shaper, &item.name, size * k, r.name.w * k);
        p.text(&name, size, r.name.x, r.name, text);
        let w = p.shaper.shape(&item.size, small * k).width / (AU_PER_PX * k);
        p.text(&item.size, small, r.size.right() - w, r.size, muted);
    }
    if let Some(r) = l.thumb {
        p.squircle(r, 1, rgb(c.muted, 150));
    }
    if let Some(all) = view.every {
        under(p, l.every, PickerPart::Every);
        let words = if all {
            px_brand::ui::ONLY_THESE_KINDS
        } else {
            px_brand::ui::EVERY_KIND
        };
        p.text(words, size, l.every.x + 8, l.every, rgb(c.blue, 255));
    }
    let can = picker.can_pick();
    p.squircle(l.pick, 9, rgb(c.blue, if can { 255 } else { 70 }));
    if picker.focus() == Some(PickerPart::Pick) {
        p.stroke(l.pick, 9, 2, text);
    }
    let words = px_brand::ui::PICK;
    let x = l.pick.x + (l.pick.w - wide(p, words)) / 2;
    p.text(words, size, x, l.pick, rgb(c.surfaces.raised, 255));
}

/// The two answers look alike: neither is what the reader ought to press.
fn paint_question(p: &mut Painter, chrome: &Chrome) {
    let (c, k) = (p.c, p.s);
    let asking = chrome.asking();
    let Some(q) = asking.question() else {
        return;
    };
    let l = asking.layout(chrome.page_rect());
    paint_panel(p, l.panel);
    let (size, small) = (lay::TEXT_CHROME, crate::asking::TEXT_ABOUT);
    let (text, muted) = (rgb(c.text, 255), rgb(c.muted, 255));
    for (at, line) in &l.ask {
        p.text(line, size, at.x, *at, text);
    }
    let site = text::fit_end(p.shaper, &q.site, lay::TEXT_ADDRESS * k, l.site.w * k);
    p.text(&site, lay::TEXT_ADDRESS, l.site.x, l.site, rgb(c.blue, 255));
    if !l.quote.is_empty() {
        p.squircle(l.quote, 9, rgb(c.surfaces.hairline, 130));
        for (at, line) in &l.quoted {
            p.text(line, small, at.x, *at, text);
        }
    }
    for (at, line) in &l.about {
        p.text(line, small, at.x, *at, muted);
    }
    for (r, part, words) in [
        (l.no, AskingPart::No, &q.no),
        (l.yes, AskingPart::Yes, &q.yes),
    ] {
        let deep = if asking.hover() == Some(part) {
            255
        } else {
            150
        };
        p.squircle(r, 9, rgb(c.surfaces.hairline, deep));
        if asking.focus() == Some(part) {
            p.stroke(r, 9, 2, rgb(c.blue, 255));
        }
        let w = p.shaper.shape(words, size * k).width / (AU_PER_PX * k);
        p.text(words, size, r.x + (r.w - w) / 2, r, text);
    }
}

/// What a page says. Its words stand in a box, so that they are not taken for the
/// window's, and the site in the color that addresses have.
fn paint_saying(p: &mut Painter, chrome: &Chrome) {
    use px_brand::ui;
    let (c, k) = (p.c, p.s);
    let saying = chrome.saying();
    let Some(said) = saying.said() else {
        return;
    };
    let l = saying.layout(chrome.page_rect());
    paint_panel(p, l.panel);
    let (size, text) = (lay::TEXT_CHROME, rgb(c.text, 255));
    let [head, yes, no] = said.wanted.words();
    p.text(head, size, l.head.x, l.head, rgb(c.muted, 255));
    let site = text::fit_end(p.shaper, &said.site, lay::TEXT_ADDRESS * k, l.site.w * k);
    p.text(&site, lay::TEXT_ADDRESS, l.site.x, l.site, rgb(c.blue, 255));
    if !l.quote.is_empty() {
        // In a box are the page's words only.
        if !said.wanted.is_ours() {
            p.squircle(l.quote, 9, rgb(c.surfaces.hairline, 130));
        }
        for (at, line) in &l.lines {
            let line = text::fit(p.shaper, line, size * k, at.w * k);
            p.text(&line, size, at.x, *at, text);
        }
    }
    if let Some(edit) = saying.seen() {
        let focused = saying.focus() == Some(SayingPart::Field);
        p.squircle(l.field, 9, rgb(c.surfaces.hairline, 80));
        let (wide, ring) = if focused {
            (2, rgb(c.blue, 255))
        } else {
            (1, rgb(c.surfaces.hairline, 255))
        };
        p.stroke(l.field, 9, wide, ring);
        let inner = Rect::new(l.field.x + 10, l.field.y, l.field.w - 20, l.field.h);
        paint_edit(p, &edit, inner, 8, focused, "");
    }
    for (r, part, words) in [
        (l.no, SayingPart::No, no),
        (l.yes, SayingPart::Yes, yes),
        (l.stop, SayingPart::Stop, ui::STOP_SAYING),
    ] {
        if r.is_empty() {
            continue;
        }
        let hovered = saying.hover() == Some(part);
        let quiet = part == SayingPart::Stop;
        if hovered || !quiet {
            p.squircle(
                r,
                9,
                rgb(c.surfaces.hairline, if hovered { 255 } else { 150 }),
            );
        }
        if saying.focus() == Some(part) {
            p.stroke(r, 9, 2, rgb(c.blue, 255));
        }
        let size = if quiet { 12 } else { size };
        let words = text::fit(p.shaper, words, size * k, r.w * k);
        let w = p.shaper.shape(&words, size * k).width / (AU_PER_PX * k);
        let color = if quiet { rgb(c.muted, 255) } else { text };
        p.text(&words, size, r.x + (r.w - w) / 2, r, color);
    }
}

/// An address as a list shows it: without `https://`, which is the usual. Anything else
/// is said.
fn shown(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    rest.strip_suffix('/').unwrap_or(rest)
}

fn paint_offers(p: &mut Painter, chrome: &Chrome) {
    let (c, k) = (p.c, p.s);
    let offers = chrome.offers();
    let (panel, rows) = offers.layout(chrome.layout().field);
    paint_panel(p, panel);
    let size = lay::TEXT_CHROME;
    let small = crate::places::TEXT_SMALL;
    for (i, (r, place)) in rows.iter().zip(offers.list()).enumerate() {
        if offers.at() == Some(i) {
            p.squircle(*r, 9, rgb(c.surfaces.hairline, 255));
        }
        // The address is what decides where it goes, so it has half the room whatever
        // the title is.
        let half = (r.w - 32) / 2;
        let title = text::fit(p.shaper, place.name(), size * k, half * k);
        let w = p.text(&title, size, r.x + 9, *r, rgb(c.text, 255));
        if !place.title.is_empty() {
            let url = text::fit_address(p.shaper, shown(&place.url), small * k, half * k);
            p.text(&url, small, r.x + 9 + w + 14, *r, rgb(c.muted, 255));
        }
    }
}

fn paint_menu(p: &mut Painter, menu: &Menu) {
    let (c, k) = (p.c, p.s);
    paint_panel(p, menu.panel());
    let size = lay::TEXT_CHROME;
    for (item, r, marked) in menu.rows() {
        if marked {
            p.squircle(r, 9, rgb(c.surfaces.hairline, 255));
        }
        match item {
            MenuItem::Gap => p.rect(
                Rect::new(r.x + 9, r.y + r.h / 2, r.w - 18, 1),
                rgb(c.surfaces.hairline, 255),
            ),
            MenuItem::Row {
                label,
                keys,
                enabled,
                ..
            } => {
                let col = if *enabled {
                    rgb(c.text, 255)
                } else {
                    rgb(c.muted, 110)
                };
                p.text(label, size, r.x + 11, r, col);
                let w = p.shaper.shape(keys, 12 * k).width / (AU_PER_PX * k);
                p.text(keys, 12, r.right() - 11 - w, r, rgb(c.muted, 255));
            }
            MenuItem::Steps { label, value, .. } => {
                p.text(label, size, r.x + 11, r, rgb(c.text, 255));
                let [less, mid, more] = Menu::step_parts(r);
                let w = p.shaper.shape(value, size * k).width / (AU_PER_PX * k);
                p.text(value, size, mid.x + (mid.w - w) / 2, mid, rgb(c.text, 255));
                icons::minus(p, less, rgb(c.text, 255));
                icons::plus(p, more, rgb(c.text, 255));
            }
        }
    }
}

/// Backdrop, soft shadow, then the window at `margin` (logical). The returned
/// canvas size is physical: `(size + 2 * margin) * scale`; with the mockups'
/// 40/36 margins, a 920 x 568 window and scale 1 this is their 1000 x 640.
pub fn paint_preview(
    chrome: &Chrome,
    shaper: &dyn TextShaper,
    theme: Theme,
    margin: Point,
) -> (DisplayList, crate::geom::Size) {
    let k = chrome.scale();
    let frame = chrome.physical_size();
    let canvas = Size::new(frame.w + 2 * margin.x * k, frame.h + 2 * margin.y * k);
    let mut list = DisplayList::new();
    let c = theme.colors();
    list.push(Item::FillRect {
        rect: PaintRect {
            x: px(0),
            y: px(0),
            width: px(canvas.w),
            height: px(canvas.h),
        },
        color: rgb(c.surfaces.backdrop, 255),
    });
    let win = Rect::new(margin.x * k, margin.y * k, frame.w, frame.h);
    let radius = chrome.config().window_radius * k;
    let peak = u32::from(c.surfaces.shadow_alpha);
    // Two layers: a wide, low key shadow that falls away from the window, and
    // a tight ambient one that keeps the edge from floating.
    shape::shadow(
        &mut list,
        win,
        radius,
        14 * k,
        36 * k,
        (peak * 9 / 10) as u8,
    );
    shape::shadow(&mut list, win, radius, 2 * k, 10 * k, (peak / 2) as u8);
    let at = Point {
        x: margin.x * k,
        y: margin.y * k,
    };
    paint(chrome, shaper, theme, at, &mut list);
    paint_panels(chrome, shaper, theme, at, &mut list);
    (list, canvas)
}

fn paint_controls(p: &mut Painter, chrome: &Chrome, layout: &Layout) {
    let cols = [p.c.red, p.c.amber, p.c.teal];
    let group_hover = chrome.hover_control().is_some();
    let coloured = chrome.config().control_dots == ControlDots::Coloured;
    for (i, r) in layout.controls.iter().enumerate() {
        if r.is_empty() {
            continue;
        }
        let col = if !chrome.window_focused() {
            // An unfocused window dims them whatever they are.
            if coloured {
                rgb(cols[i], 102)
            } else {
                rgb(p.c.muted, 56)
            }
        } else if group_hover {
            rgb(cols[i], 255)
        } else if coloured {
            rgb(cols[i], 230)
        } else {
            // Neutral: one grey, no meaning, until the pointer is over them.
            rgb(p.c.muted, 105)
        };
        p.squircle(*r, 5, col);
    }
}

fn paint_tabs(p: &mut Painter, chrome: &Chrome, layout: &Layout) {
    let strip = chrome.tabs();
    let c = p.c;
    p.clip(layout.tab_view);
    for (i, (tab, slot)) in strip.tabs().iter().zip(&layout.tabs).enumerate() {
        if slot.rect.is_empty() {
            continue;
        }
        let full = slot.full;
        let active = strip.active_index() == Some(i);
        let hovered = matches!(strip.hover(), Hover::Tab(j) | Hover::Close(j) if j == i);
        if active {
            p.squircle(full, lay::TAB_RADIUS, rgb(c.surfaces.raised, 255));
            p.stroke(full, lay::TAB_RADIUS, 1, rgb(c.surfaces.hairline, 255));
        } else if hovered {
            p.squircle(full, lay::TAB_RADIUS, rgb(c.surfaces.raised, 150));
        }
        // The favicon slot: the chrome's own dot, a ring while loading.
        let (cx, cy) = ((full.x + 16) * SUB, (full.y + lay::TAB_H / 2) * SUB);
        let dot = if active {
            rgb(c.teal, 255)
        } else {
            rgb(c.muted, 128)
        };
        if tab.apart && !tab.loading {
            let r = Rect::new(full.x + 6, full.y + lay::TAB_H / 2 - 10, 20, 20);
            icons::programs(p, r, dot, false);
        } else if tab.loading {
            p.ring(cx, cy, 36, 13, dot);
        } else {
            p.circle(cx, cy, 36, dot);
        }
        // Title.
        let show_close = !slot.close.is_empty() && (active || hovered);
        let right = if show_close {
            slot.close.x - 4
        } else {
            full.right() - 12
        };
        let tx = full.x + 30;
        let room = right - tx;
        if room >= 8 {
            let title = text::fit(
                p.shaper,
                tab.display_title(),
                lay::TEXT_CHROME * p.s,
                room * p.s,
            );
            let col = if active { c.text } else { c.muted };
            p.text(&title, lay::TEXT_CHROME, tx, full, rgb(col, 255));
        }
        if show_close {
            let close_hover = strip.hover() == Hover::Close(i);
            if close_hover {
                p.squircle(slot.close, 7, rgb(c.surfaces.hairline, 255));
            }
            let col = rgb(if close_hover { c.text } else { c.muted }, 255);
            icons::close(p, slot.close, col);
        }
    }
    // Overflow cues: the tabs fade into the strip where more lie beyond.
    let v = layout.tab_view;
    let fade = [255u8, 200, 130, 60];
    if layout.scroll > 0 {
        for (k, a) in fade.iter().enumerate() {
            let w = 4;
            p.rect(
                Rect::new(v.x + k as i32 * w, 0, w, lay::STRIP_H),
                rgb(c.surfaces.bar, *a),
            );
        }
    }
    if layout.scroll < layout.scroll_max {
        for (k, a) in fade.iter().enumerate() {
            let w = 4;
            p.rect(
                Rect::new(v.right() - (k as i32 + 1) * w, 0, w, lay::STRIP_H),
                rgb(c.surfaces.bar, *a),
            );
        }
    }
    p.pop();
    // New tab.
    let nt = layout.new_tab;
    let hot = strip.hover() == Hover::NewTab;
    if hot {
        p.squircle(nt, lay::BUTTON_RADIUS, rgb(c.surfaces.raised, 255));
    }
    icons::new_tab(p, nt, rgb(if hot { c.text } else { c.muted }, 255));
}

fn paint_toolbar(p: &mut Painter, chrome: &Chrome, layout: &Layout) {
    let c = p.c;
    let tb = chrome.toolbar();
    for (b, r) in [
        (ToolButton::Back, layout.back),
        (ToolButton::Forward, layout.forward),
        (ToolButton::Reload, layout.reload),
        (ToolButton::Overflow, layout.overflow),
        (ToolButton::Programs, layout.programs),
    ] {
        if r.is_empty() {
            continue;
        }
        let enabled = tb.enabled(b);
        if enabled && tb.pressed() == Some(b) {
            p.squircle(r, lay::BUTTON_RADIUS, rgb(c.surfaces.hairline, 255));
        } else if enabled && tb.hover() == Some(b) {
            p.squircle(r, lay::BUTTON_RADIUS, rgb(c.surfaces.raised, 255));
        }
        let col = if !enabled {
            rgb(c.muted, 90)
        } else if tb.hover() == Some(b) || b != ToolButton::Overflow {
            rgb(c.text, 255)
        } else {
            rgb(c.muted, 255)
        };
        match b {
            ToolButton::Back => icons::back(p, r, col),
            ToolButton::Forward => icons::forward(p, r, col),
            ToolButton::Reload if tb.is_loading() => icons::stop(p, r, col),
            ToolButton::Reload => icons::reload(p, r, col),
            ToolButton::Overflow => icons::menu(p, r, col),
            ToolButton::Programs => {
                icons::programs(p, r, col, chrome.programs() == Some(true));
            }
        }
    }
}

/// The keyboard focus ring: 2 px of the focus blue, one pixel clear of the
/// control, on any control Tab has reached. The address field draws its own
/// (it is the editing state).
fn paint_focus(p: &mut Painter, chrome: &Chrome, layout: &Layout) {
    let Some(stop) = chrome.focus_stop() else {
        return;
    };
    let (r, radius) = match stop {
        Stop::ActiveTab => {
            let Some(slot) = chrome
                .tabs()
                .active_index()
                .and_then(|i| layout.tabs.get(i))
            else {
                return;
            };
            if slot.rect.is_empty() {
                return;
            }
            (slot.full, lay::TAB_RADIUS)
        }
        Stop::NewTab => (layout.new_tab, lay::BUTTON_RADIUS),
        Stop::Back => (layout.back, lay::BUTTON_RADIUS),
        Stop::Forward => (layout.forward, lay::BUTTON_RADIUS),
        Stop::Reload => (layout.reload, lay::BUTTON_RADIUS),
        Stop::Overflow => (layout.overflow, lay::BUTTON_RADIUS),
        Stop::Programs => (layout.programs, lay::BUTTON_RADIUS),
        Stop::Field => return,
    };
    let blue = rgb(p.c.blue, 255);
    if stop == Stop::ActiveTab {
        p.clip(Rect::new(0, 0, layout.size.w, lay::STRIP_H));
    }
    p.stroke(r.inset(-3), radius + 3, 2, blue);
    if stop == Stop::ActiveTab {
        p.pop();
    }
}

fn paint_address(p: &mut Painter, chrome: &Chrome, layout: &Layout) {
    let c = p.c;
    let a = chrome.address();
    let f = layout.field;
    p.squircle(f, lay::FIELD_RADIUS, rgb(c.surfaces.raised, 255));
    if a.is_editing() {
        // The focus ring: blue, 2 px, drawn inside the field. Colour is not the
        // only cue: it is also a different shape from the idle field's edge.
        p.stroke(f, lay::FIELD_RADIUS, 2, rgb(c.blue, 255));
    }
    // Isolated chip.
    if a.is_isolated() && !layout.chip.is_empty() {
        let ch = layout.chip;
        p.stroke(ch, lay::CHIP_RADIUS, 1, rgb(c.teal, 115));
        let (cx, cy) = ((ch.x + 15) * SUB, (ch.y + ch.h / 2) * SUB);
        p.ring(cx, cy, 34, 13, rgb(c.teal, 255));
        p.circle(cx, cy, 12, rgb(c.teal, 255));
        p.text(
            px_brand::ui::ISOLATED,
            lay::TEXT_CHIP,
            ch.x + 27,
            ch,
            rgb(c.teal, 255),
        );
    }
    let band = Rect::new(
        layout.text_x,
        f.y,
        (layout.text_right - layout.text_x).max(0),
        f.h,
    );
    if band.is_empty() {
        return;
    }
    p.clip(band);
    let k = p.s;
    if a.is_editing() {
        let (visible, caret) = a.visible_text();
        let shaped = p.shaper.shape(&visible, lay::TEXT_ADDRESS * k);
        // Physical x of a byte index.
        let ox = p.origin.x;
        let x_of = |i: usize| (layout.text_x * k) + shaped.x_at(i) / AU_PER_PX + ox;
        let iy = (f.y + 7) * k + p.origin.y;
        let ih = (f.h - 14) * k;
        if let (Some((s0, s1)), None) = (a.selection(), a.preedit_range()) {
            let (x0, x1) = (x_of(s0), x_of(s1));
            p.rect_px(Rect::new(x0, iy, x1 - x0, ih), rgb(c.blue, 90));
        }
        if visible.is_empty() {
            p.text(
                px_brand::ui::ADDRESS_PLACEHOLDER,
                lay::TEXT_ADDRESS,
                layout.text_x,
                f,
                rgb(c.muted, 255),
            );
        } else {
            p.text(
                &visible,
                lay::TEXT_ADDRESS,
                layout.text_x,
                f,
                rgb(c.text, 255),
            );
        }
        if let Some((a0, a1)) = a.preedit_range() {
            let (x0, x1) = (x_of(a0), x_of(a1));
            p.rect_px(
                Rect::new(x0, (f.y + f.h - 9) * k + p.origin.y, x1 - x0, k.line(1)),
                rgb(c.text, 255),
            );
        }
        if chrome.window_focused() {
            p.rect_px(Rect::new(x_of(caret), iy, k.line(1), ih), rgb(c.text, 255));
        }
    } else if a.display().is_empty() {
        p.text(
            px_brand::ui::ADDRESS_PLACEHOLDER,
            lay::TEXT_ADDRESS,
            layout.text_x,
            f,
            rgb(c.muted, 255),
        );
    } else {
        paint_parts(p, a.display(), lay::TEXT_ADDRESS, layout.text_x, band.w, f);
    }
    p.pop();
}

/// The parts of an address from `x` on, whose site is within `wide` whatever else is.
fn paint_parts(p: &mut Painter, shown: &UrlDisplay, size: i32, x: i32, wide: i32, band: Rect) {
    let (c, k) = (p.c, p.s);
    let size = size * k;
    // Segments abut in physical pixels; track the pen in 1/60 px so no
    // sub-pixel remainder is lost between them.
    let mut pen_au = x * k * AU_PER_PX;
    let base = text::baseline_in(p.shaper, size, band.y * k, band.h * k);
    let note = (!shown.note.is_empty()).then(|| (format!("{}  ", shown.note), c.muted));
    let noted = note.as_ref();
    let noted = noted.map_or(0, |(words, _)| text::width_px(p.shaper, words, size));
    let parts = shown.fitted(p.shaper, size, wide * k - noted);
    let parts = parts.into_iter().map(|seg| {
        let col = match seg.emphasis {
            Emphasis::Strong => c.text,
            Emphasis::Muted => c.muted,
        };
        (seg.text, col)
    });
    for (words, col) in note.into_iter().chain(parts) {
        let shaped = p.shaper.shape(&words, size);
        let glyph_x = pen_au / AU_PER_PX;
        text::push(
            p.list,
            &shaped,
            glyph_x + p.origin.x,
            base + p.origin.y,
            rgb(col, 255),
        );
        pen_au += shaped.width;
    }
}

/// Where the link leads that the pointer is on, in the look that the address bar has.
fn paint_leads(p: &mut Painter, chrome: &Chrome, shown: &UrlDisplay) {
    const INSET: i32 = 11;
    let (k, size) = (p.s, crate::places::TEXT_SMALL);
    let mut all = String::new();
    if !shown.note.is_empty() {
        all = format!("{}  ", shown.note);
    }
    all.extend(shown.segments.iter().map(|s| s.text.as_str()));
    // A logical pixel more than it takes, so that nothing is cut for a rounded width.
    let wide = k.back(text::width_px(p.shaper, &all, size * k)) + 1;
    let r = chrome.leads_rect(wide + 2 * INSET);
    if r.w <= 2 * INSET {
        return;
    }
    p.squircle(r, r.h / 2, rgb(p.c.surfaces.raised, 255));
    p.stroke(r, r.h / 2, 1, rgb(p.c.surfaces.hairline, 255));
    let within = Rect::new(r.x + INSET, r.y, r.w - 2 * INSET, r.h);
    p.clip(within);
    paint_parts(p, shown, size, within.x, within.w, within);
    p.pop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::PlatformConfig;
    use crate::geom::Size;
    use crate::tabs::{Tab, TabId};
    use crate::text::testing::Mono;

    fn chrome(scale: u32) -> Chrome {
        let mut c = Chrome::new(PlatformConfig::desktop(), Size::new(920, 568));
        c.set_scale(Scale::from_dpi(scale * 96));
        c.set_tabs(vec![Tab::new(TabId(1), "One", false)], Some(TabId(1)));
        c
    }

    #[test]
    fn baselines_are_exact_per_scale() {
        // The baseline at scale k is the baseline of the k-times font in the
        // k-times band: no rounding of the 1x answer up to k.
        let band = Rect::new(0, 8, 190, 32);
        for k in 1..=3 {
            let mut list = DisplayList::new();
            let p = Painter {
                list: &mut list,
                origin: Point::default(),
                s: Scale::from_dpi(96 * k as u32),
                size: Default::default(),
                c: Theme::Dark.colors(),
                shaper: &Mono,
            };
            let want = text::baseline_in(&Mono, 13 * k, 8 * k, 32 * k);
            assert_eq!(p.baseline(13, band), want, "scale {k}");
        }
    }

    #[test]
    fn the_frame_is_scale_times_the_window_and_still_balanced() {
        for k in 1..=3u32 {
            let c = chrome(k);
            let (list, size) = paint_preview(&c, &Mono, Theme::Light, Point { x: 40, y: 36 });
            assert_eq!(size.w, 1000 * k as i32);
            assert_eq!(size.h, 640 * k as i32);
            assert!(list.clips_balanced());
        }
    }

    #[test]
    fn a_hairline_is_scale_device_pixels_thick() {
        for k in 1..=3u32 {
            let c = chrome(k);
            let mut list = DisplayList::new();
            paint(&c, &Mono, Theme::Dark, Point::default(), &mut list);
            let canvas = px_paint::rasterize(&list, 920 * k, 568 * k).unwrap();
            let hair = crate::theme::Theme::Dark.colors().surfaces.hairline;
            let want = [hair.0, hair.1, hair.2, 255];
            let y0 = ((lay::CHROME_H - 1) * k as i32) as u32;
            let x = 600 * k;
            for dy in 0..k {
                assert_eq!(canvas.pixel(x, y0 + dy), Some(want), "scale {k} row {dy}");
            }
            assert_ne!(canvas.pixel(x, y0 + k), Some(want));
        }
    }

    /// A screen between two whole scales: what is straight is as sharp, and the window goes
    /// to its last pixel.
    #[test]
    fn lines_are_whole_pixels_at_every_scale() {
        for (dpi, thick) in [(120, 1), (144, 1), (168, 1), (216, 2)] {
            let mut c = chrome(1);
            let k = Scale::from_dpi(dpi);
            let frame = Size::new(920 * k + 1, 568 * k - 1);
            c.fit(k, frame);
            let mut list = DisplayList::new();
            paint(&c, &Mono, Theme::Dark, Point::default(), &mut list);
            let canvas = px_paint::rasterize(&list, frame.w as u32, frame.h as u32).unwrap();
            let hair = Theme::Dark.colors().surfaces.hairline;
            let hair = Some([hair.0, hair.1, hair.2, 255]);
            let x = (600 * k) as u32;
            let y = ((lay::CHROME_H - 1) * k) as u32;
            for dy in 0..thick {
                assert_eq!(canvas.pixel(x, y + dy), hair, "{dpi} row {dy}");
            }
            assert_ne!(canvas.pixel(x, y - 1), hair);
            assert_ne!(canvas.pixel(x, y + thick), hair);
            // The line round the window is at its very edges.
            let (right, bottom) = (frame.w as u32 - 1, frame.h as u32 - 1);
            assert_eq!(canvas.pixel(right, bottom / 2), hair, "{dpi}");
            assert_eq!(canvas.pixel(x, bottom), hair, "{dpi}");
        }
    }

    #[test]
    fn controls_are_neutral_until_hovered() {
        use crate::input::{Event, PointerEvent, PointerKind};
        let render = |c: &Chrome| {
            let mut list = DisplayList::new();
            paint(c, &Mono, Theme::Dark, Point::default(), &mut list);
            px_paint::rasterize(&list, 920, 568).unwrap()
        };
        let mut c = chrome(1);
        let dot = c.layout().controls[0].center();
        let idle = render(&c).pixel(dot.x as u32, dot.y as u32).unwrap();
        let red = Theme::Dark.colors().red;
        // Neutral: blue is not far below red as it is for the coloured dot.
        assert!(
            i32::from(idle[0]) - i32::from(idle[2]) < 40,
            "grey at rest: {idle:?}"
        );
        c.event(
            Event::Pointer(PointerEvent::new(dot.x, dot.y, PointerKind::Move)),
            &Mono,
        );
        let hot = render(&c).pixel(dot.x as u32, dot.y as u32).unwrap();
        assert_eq!([hot[0], hot[1], hot[2]], [red.0, red.1, red.2]);
        let mut cfg = PlatformConfig::desktop();
        cfg.control_dots = ControlDots::Coloured;
        let mut c2 = chrome(1);
        c2.set_config(cfg);
        let always = render(&c2).pixel(dot.x as u32, dot.y as u32).unwrap();
        assert!(
            i32::from(always[0]) - i32::from(always[2]) > 40,
            "{always:?}"
        );
    }
}
