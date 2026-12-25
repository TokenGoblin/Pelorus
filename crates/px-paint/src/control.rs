//! The insides of form controls.
//!
//! The box of a control (background, border, padding) is CSS and painted like any other.
//! What is in it is not the page's, and changes without the page changing: letters
//! typed, a box ticked, the caret. So [`crate::build_scene`] leaves a [`Slot`] where the
//! content goes, and [`crate::scene::Scene::draw`] calls back to have it drawn every
//! time the page is put on the screen. Typing costs a repaint and no layout.
//!
//! [`draw`] draws one control as a [`Look`] says it stands. [`Slot::text`] is the text
//! in it exactly as drawn, for whoever has to find the letter under the pointer.
//!
//! The parts drawn without CSS (tick, dot, arrow, slider) follow the page's `appearance`:
//! `none` leaves the box to the page. They are soft-cornered like everything of ours
//! (`docs/brand/ui-direction.md`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

pub use px_css::controls::Zoom;
use px_css::controls::{ControlStyle, Part};
use px_dom::NodeId;
use px_dom::form::{Bar, Control, Kind, Row, Tone};
use px_layout::control::{FieldText, MENU_ARROW, centred, is_hidden, masked, style_of};
use px_layout::geom::{Au, px};
use px_layout::scroll::SpaceId;
use px_layout::text::{Align, TextStyle};

use crate::display_list::{
    BorderSide, BorderStyle, Color, Corner, CornerShape, DisplayList, FontId, ImageData,
    ImageFilter, Item, PositionedGlyph, Rect, RoundedRect,
};

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color { r, g, b, a: 255 }
}

/// What is on, and how far a slider is.
const ACCENT: Color = rgb(0x0b, 0x57, 0xd0);
const EDGE: Color = rgb(0x76, 0x76, 0x80);
const FAINT: Color = rgb(0xc9, 0xc9, 0xd2);
const PAPER: Color = rgb(0xff, 0xff, 0xff);
const DULL: Color = rgb(0xec, 0xec, 0xf0);
const INK: Color = rgb(0x1b, 0x1b, 0x1f);
const MUTED: Color = rgb(0x75, 0x75, 0x7f);
/// Behind chosen text and chosen options.
const CHOSEN: Color = rgb(0xb9, 0xd4, 0xfb);

/// How high one row of a list that pops up is, in px.
pub const ROW: i32 = 26;
/// Its padding above the first and below the last.
pub const ROW_PAD: i32 = 6;

/// Where the inside of a control goes.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub node: NodeId,
    pub space: SpaceId,
    /// The box of the control, border included, on the unscrolled page.
    pub frame: Rect,
    /// Its content box.
    pub content: Rect,
    pub style: ControlStyle,
    text: TextStyle,
    many_lines: bool,
    /// How round the corners are that the parts of a bar are cut to.
    round: Au,
}

/// How a control stands, as far as the control itself does not know.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// The text to show in place of the control's own: with what is being composed in it.
    pub shown: Option<String>,
    /// Before which byte of the text shown the caret is, when it has one.
    pub caret: Option<usize>,
    pub chosen: Option<(usize, usize)>,
    /// What is being composed, underlined.
    pub composing: Option<(usize, usize)>,
    /// How far its content is scrolled.
    pub scroll: (Au, Au),
}

impl Slot {
    pub(crate) fn new(
        dom: px_css::view::Dom<'_>,
        node: NodeId,
        kind: Kind,
        space: SpaceId,
        frame: Rect,
        borders: [Au; 4],
        padding: [Au; 4],
    ) -> Option<Slot> {
        let many_lines = matches!(kind, Kind::Area { .. });
        let [t, r, b, l]: [Au; 4] = std::array::from_fn(|i| {
            borders.get(i).copied().unwrap_or(Au(0)) + padding.get(i).copied().unwrap_or(Au(0))
        });
        let width = (frame.width - l - r).max(Au(0));
        Some(Slot {
            node,
            space,
            frame,
            content: Rect {
                x: frame.x + l,
                y: frame.y + t,
                width,
                height: (frame.height - t - b).max(Au(0)),
            },
            style: px_css::controls::control_style(dom, node, width)?,
            text: style_of(dom, node, many_lines)?,
            many_lines,
            round: Au(0),
        })
    }

    /// The same, with its parts cut to corners that are so round.
    pub(crate) fn rounded(mut self, round: Au) -> Slot {
        self.round = round;
        self
    }

    /// The same, moved.
    #[must_use]
    pub fn shifted(mut self, (dx, dy): (Au, Au)) -> Slot {
        for r in [&mut self.frame, &mut self.content] {
            r.x += dx;
            r.y += dy;
        }
        self
    }

    /// The text of a field as it is laid out in it. For a password, its dots.
    #[must_use]
    pub fn text(&self, control: &Control, shown: Option<&str>) -> FieldText {
        let text = shown.unwrap_or(&control.value);
        let hidden = is_hidden(control.kind).then(|| masked(text, 0).0);
        FieldText::new(
            hidden.as_deref().unwrap_or(text),
            self.text,
            self.content.width,
        )
    }

    /// Where the first line of a [`FieldText`] in it is, unscrolled.
    #[must_use]
    pub fn origin(&self, text: &FieldText) -> (Au, Au) {
        let down = if self.many_lines {
            Au(0)
        } else {
            centred(self.content.height, text.line_height)
        };
        (self.content.x, self.content.y + down)
    }

    /// The scroll position nearest `scroll` at which the caret before byte `at` of `text`
    /// is seen; with `at` `None`, the nearest there is.
    #[must_use]
    pub fn scrolled(&self, text: &FieldText, at: Option<usize>, scroll: (Au, Au)) -> (Au, Au) {
        let room = self.content;
        // The caret itself is a pixel wide.
        let most = (
            (text.width + px(1) - room.width).max(Au(0)),
            if self.many_lines {
                (text.height() - room.height).max(Au(0))
            } else {
                Au(0)
            },
        );
        let (mut x, mut y) = scroll;
        if let Some(at) = at {
            let (left, line) = text.caret(at);
            let top = text.line_height * i32::try_from(line).unwrap_or(0);
            x = x.max(left + px(1) - room.width).min(left);
            if self.many_lines {
                y = y.max(top + text.line_height - room.height).min(top);
            }
        }
        (x.min(most.0).max(Au(0)), y.min(most.1).max(Au(0)))
    }

    /// The rows of a list box that fit in it, and how high each is.
    #[must_use]
    pub fn row_height(&self) -> Au {
        self.text.line_height.max(px(1))
    }

    /// The style its text has, for what is drawn beside it.
    #[must_use]
    pub fn text_style(&self) -> TextStyle {
        self.text
    }
}

fn soft(rect: Rect, r: Au) -> RoundedRect {
    let c = Corner {
        rx: r,
        ry: r,
        shape: CornerShape::SQUIRCLE,
    };
    RoundedRect::new(rect, [c; 4])
}

fn round(rect: Rect) -> RoundedRect {
    let c = Corner {
        rx: rect.width / 2,
        ry: rect.height / 2,
        shape: CornerShape::ROUND,
    };
    RoundedRect::new(rect, [c; 4])
}

fn inset(r: Rect, by: Au) -> Rect {
    Rect {
        x: r.x + by,
        y: r.y + by,
        width: (r.width - by - by).max(Au(0)),
        height: (r.height - by - by).max(Au(0)),
    }
}

fn fill(list: &mut DisplayList, shape: RoundedRect, color: Color) {
    list.push(Item::FillRoundedRect { shape, color });
}

fn color([r, g, b, a]: [u8; 4]) -> Color {
    Color { r, g, b, a }
}

fn sides(width: Au, color: Color) -> [BorderSide; 4] {
    [BorderSide {
        width,
        style: BorderStyle::Solid,
        color,
    }; 4]
}

/// A mark drawn as strokes: an SVG path in a box of ten by ten.
const TICK: &str = "M2 5.3L4.2 7.5L8 2.9";
const ARROW: &str = "M1.5 3.5L5 7L8.5 3.5";

const BACK: &str = "M6.5 1.5L3 5L6.5 8.5";
const ON: &str = "M3.5 1.5L7 5L3.5 8.5";
/// A leaf of a calendar.
const LEAF: &str = "M1.5 2.5H8.5V8.7H1.5ZM1.5 4.7H8.5M3.4 1.2V3M6.6 1.2V3";
/// The room a [`LEAF`] takes at the end of its field.
const LEAF_ROOM: i32 = 20;

const GRIP: &str = "M9 2.5L2.5 9M9 6L6 9";

/// How large the corner is that a box is dragged by, in px.
pub const GRIP_SIZE: i32 = 14;

/// The corner that a box is dragged larger by, at the end of what is inside its borders.
pub(crate) fn grip(list: &mut DisplayList, inside: Rect) {
    let size = Au(GRIP_SIZE * 60).min(inside.width).min(inside.height);
    let rect = Rect {
        x: inside.x + inside.width - size,
        y: inside.y + inside.height - size,
        width: size,
        height: size,
    };
    mark(list, GRIP, rect, color([0x8a, 0x8a, 0x94, 255]));
}

fn mark(list: &mut DisplayList, path: &'static str, rect: Rect, c: Color) {
    type Key = (&'static str, u32, u32, [u8; 4]);
    thread_local! {
        static DRAWN: RefCell<BTreeMap<Key, Option<Arc<ImageData>>>> =
            const { RefCell::new(BTreeMap::new()) };
    }
    let size = |v: Au| u32::try_from(v.to_nearest_px()).unwrap_or(0).min(512);
    let (w, h) = (size(rect.width), size(rect.height));
    if w == 0 || h == 0 {
        return;
    }
    let ink = [c.r, c.g, c.b, c.a];
    let image = DRAWN.with(|d| {
        d.borrow_mut()
            .entry((path, w, h, ink))
            .or_insert_with(|| {
                let svg = format!(
                    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'>\
                     <path d='{path}' fill='none' stroke='currentColor' stroke-width='1.6' \
                     stroke-linecap='round' stroke-linejoin='round'/></svg>"
                );
                let img = px_image::svg::Document::parse(svg.as_bytes())
                    .ok()?
                    .render(w, h, ink, &px_image::Limits::default())
                    .ok()?;
                Some(Arc::new(ImageData {
                    width: img.width,
                    height: img.height,
                    natural: (img.width, img.height),
                    rgba: img.rgba,
                }))
            })
            .clone()
    });
    if let Some(i) = image.and_then(|i| list.add_image(&i)) {
        list.push(Item::Image {
            rect,
            image: i,
            filter: ImageFilter::Nearest,
        });
    }
}

/// Draw the lines of `text` that show in `clip`, its first at `(x, y)`.
fn lines(
    list: &mut DisplayList,
    text: &FieldText,
    style: &TextStyle,
    (x, y): (Au, Au),
    clip: Rect,
    ink: Color,
) {
    let mut top = y;
    for l in &text.lines {
        let next = top + text.line_height;
        if next >= clip.y && top <= clip.y + clip.height {
            for run in &l.runs {
                let (left, base) = (x + l.x + run.inline_offset, top + text.baseline);
                let glyphs: Vec<PositionedGlyph> = run
                    .glyphs
                    .iter()
                    .map(|g| PositionedGlyph {
                        glyph_id: g.glyph_id,
                        x: left + g.x,
                        y: base + g.y,
                    })
                    .collect();
                // A run beyond the list's bounds is dropped, not truncated.
                let _ = list.push_glyph_run(FontId(run.font.0), style.size, ink, &glyphs);
            }
        }
        top = next;
    }
}

/// One line of text in the middle of `rect`'s height, cut off at its sides.
fn label(list: &mut DisplayList, text: &str, style: &TextStyle, rect: Rect, ink: Color) {
    let down = centred(rect.height, style.line_height);
    label_at(list, text, style, (rect, rect.y + down), ink);
}

/// One line of text whose top is at `y`, cut off at the sides of `rect`.
fn label_at(
    list: &mut DisplayList,
    text: &str,
    style: &TextStyle,
    (rect, y): (Rect, Au),
    ink: Color,
) {
    let laid = FieldText::new(text, *style, rect.width);
    list.push(Item::PushClip { rect });
    lines(list, &laid, style, (rect.x, y), rect, ink);
    list.push(Item::PopClip);
}

/// Draw the inside of `slot`, which is where it is on the screen.
pub fn draw(list: &mut DisplayList, slot: &Slot, control: &Control, look: &Look) {
    let k = |n| slot.style.zoom.px(n);
    if !slot.style.visible {
        return;
    }
    let ink = color(slot.style.color);
    match control.kind {
        Kind::Text(px_dom::form::TextKind::Color) => {
            if let Some([r, g, b]) = rgb_of(&control.value) {
                draw_swatch(list, slot.content, Color { r, g, b, a: 255 }, k(3));
            }
        }
        Kind::Text(k) => {
            draw_text(list, slot, control, look, ink);
            if k.has_calendar() && slot.style.native {
                draw_leaf(list, slot, ink);
            }
        }
        Kind::Area { .. } => draw_text(list, slot, control, look, ink),
        Kind::Checkbox | Kind::Radio if slot.style.native => draw_check(list, slot, control),
        Kind::Range => draw_range(list, slot, control),
        Kind::Menu => {
            let text = control
                .chosen()
                .and_then(|i| control.choices.get(i))
                .map_or("", |c| c.label.as_str());
            // Letters lower than the line go on over the padding.
            let mut rect = Rect {
                y: slot.frame.y,
                height: slot.frame.height,
                ..slot.content
            };
            if slot.style.native {
                let size = k(10);
                let (f, inside) = (slot.frame, slot.content);
                rect.width = (rect.width - k(MENU_ARROW)).max(Au(0));
                let x = if slot.text.rtl {
                    rect.x = inside.x + inside.width - rect.width;
                    inside.x + k(1)
                } else {
                    inside.x + inside.width - size - k(1)
                };
                mark(
                    list,
                    ARROW,
                    Rect {
                        x,
                        y: f.y + centred(f.height, size),
                        width: size,
                        height: size,
                    },
                    ink,
                );
            }
            let mut down = centred(slot.content.height, slot.text.line_height);
            if !slot.style.native {
                // A line that is higher than its room starts at the top of it.
                down = down.max(Au(0));
            }
            let y = slot.content.y + down;
            label_at(list, text, &slot.text, (rect, y), ink);
        }
        Kind::List { .. } => draw_list(list, slot, control, look, ink),
        Kind::Submit | Kind::Reset | Kind::Button | Kind::Image | Kind::File => {
            let mut style = slot.text;
            if style.align == Align::Justify {
                style.align = Align::Center;
            }
            let rect = Rect {
                y: slot.frame.y,
                height: slot.frame.height,
                ..slot.content
            };
            let y = slot.content.y + centred(slot.content.height, style.line_height);
            label_at(list, &control.says(), &style, (rect, y), ink);
        }
        Kind::Bar(bar) => draw_bar(list, slot, bar),
        Kind::Checkbox | Kind::Radio | Kind::Hidden => {}
    }
}

/// The mark that says a field opens a calendar, where the longest it is typed leaves room.
fn draw_leaf(list: &mut DisplayList, slot: &Slot, ink: Color) {
    let k = |n| slot.style.zoom.px(n);
    let typed = FieldText::new("0000-00-00 00:00", slot.text, slot.content.width).width;
    if slot.content.width < typed + k(LEAF_ROOM) {
        return;
    }
    let (inside, size) = (slot.content, k(14));
    let x = if slot.text.rtl {
        inside.x
    } else {
        inside.x + inside.width - size
    };
    let rect = Rect {
        x,
        y: slot.frame.y + centred(slot.frame.height, size),
        width: size,
        height: size,
    };
    mark(list, LEAF, rect, Color { a: 170, ..ink });
}

fn draw_text(list: &mut DisplayList, slot: &Slot, control: &Control, look: &Look, ink: Color) {
    let k = |n| slot.style.zoom.px(n);
    let shown = look.shown.as_deref().unwrap_or(&control.value);
    let text = slot.text(control, Some(shown));
    // The caret goes a pixel past the last letter; letters lower than the line go on
    // over the padding of a single line.
    let room = Rect {
        width: slot.content.width + k(1),
        ..slot.content
    };
    let clip = if slot.many_lines {
        room
    } else {
        Rect {
            y: slot.frame.y,
            height: slot.frame.height,
            ..room
        }
    };
    list.push(Item::PushClip { rect: clip });
    let (x, y) = slot.origin(&text);
    if shown.is_empty() && !control.placeholder.is_empty() {
        let hint = FieldText::new(&control.placeholder, slot.text, slot.content.width);
        let ink = color(slot.style.placeholder);
        lines(list, &hint, &slot.text, (x, y), clip, ink);
    }
    let (x, y) = (x - look.scroll.0, y - look.scroll.1);
    let place = |at: usize| {
        if is_hidden(control.kind) {
            masked(shown, at).1
        } else {
            at
        }
    };
    let line_top = |n: usize| y + text.line_height * i32::try_from(n).unwrap_or(0);
    if let Some((a, b)) = look.chosen {
        for (left, width, n) in text.boxes(place(a), place(b)) {
            let rect = Rect {
                x: x + left,
                y: line_top(n),
                width,
                height: text.line_height,
            };
            fill(list, soft(rect, k(3)), CHOSEN);
        }
    }
    lines(list, &text, &slot.text, (x, y), clip, ink);
    if let Some((a, b)) = look.composing {
        for (left, width, n) in text.boxes(place(a), place(b)) {
            list.push(Item::FillRect {
                rect: Rect {
                    x: x + left,
                    y: line_top(n) + text.baseline + k(2),
                    width,
                    height: k(1),
                },
                color: ink,
            });
        }
    }
    if let Some(at) = look.caret {
        let (left, n) = text.caret(place(at));
        list.push(Item::FillRect {
            rect: Rect {
                x: x + left,
                y: line_top(n),
                width: k(1),
                height: text.line_height,
            },
            color: color(slot.style.caret),
        });
    }
    if slot.many_lines {
        bar(
            list,
            slot.content,
            text.height(),
            look.scroll.1,
            slot.style.zoom,
        );
    }
    list.push(Item::PopClip);
}

/// A thumb at the right of `room`, for content `whole` high scrolled down by `at`.
fn bar(list: &mut DisplayList, room: Rect, whole: Au, at: Au, zoom: Zoom) {
    if whole <= room.height || room.height < zoom.px(24) {
        return;
    }
    let part = |v: Au| {
        let n = i64::from(v.to_nearest_px()) * i64::from(room.height.to_nearest_px());
        i32::try_from(n / i64::from(whole.to_nearest_px().max(1))).unwrap_or(0)
    };
    let height = px(part(room.height)).max(zoom.px(16));
    let rect = Rect {
        x: room.x + room.width - zoom.px(5),
        y: (room.y + px(part(at))).min(room.y + room.height - height),
        width: zoom.px(4),
        height,
    };
    fill(
        list,
        soft(rect, zoom.px(2)),
        Color {
            a: 176,
            ..rgb(118, 118, 126)
        },
    );
}

/// What a control that is on is drawn in, and what is drawn on that.
fn accent(slot: &Slot) -> (Color, Color) {
    let Some(c) = slot.style.accent.map(color) else {
        return (ACCENT, PAPER);
    };
    // As bright as it looks, in thousandths of 255.
    let bright = u32::from(c.r) * 299 + u32::from(c.g) * 587 + u32::from(c.b) * 114;
    (c, if bright > 170_000 { INK } else { PAPER })
}

fn draw_check(list: &mut DisplayList, slot: &Slot, control: &Control) {
    // Square, in the middle of whatever size the page gave it.
    let c = slot.content;
    let size = c.width.min(c.height);
    let rect = Rect {
        x: c.x + centred(c.width, size),
        y: c.y + centred(c.height, size),
        width: size,
        height: size,
    };
    let shape = |r: Rect| {
        if control.kind == Kind::Radio {
            round(r)
        } else {
            soft(r, px((size.to_nearest_px() / 3).max(1)))
        }
    };
    let (on, edge) = if control.disabled {
        (FAINT, FAINT)
    } else {
        (accent(slot).0, EDGE)
    };
    let mark_ink = accent(slot).1;
    if !control.checked {
        let paper = if control.disabled { DULL } else { PAPER };
        fill(list, shape(rect), paper);
        list.push(Item::RoundedBorder {
            shape: shape(rect),
            sides: sides(slot.style.zoom.px(1), edge),
        });
        return;
    }
    fill(list, shape(rect), on);
    if control.kind == Kind::Radio {
        fill(list, round(inset(rect, size * 3 / 10)), mark_ink);
    } else {
        mark(list, TICK, inset(rect, size / 13), mark_ink);
    }
}

/// How wide the thumb of a range is where the page does not say, in px.
const THUMB: i32 = 14;

/// How wide and high the thumb of a range is.
fn thumb_size(slot: &Slot) -> (Au, Au) {
    let k = |n| slot.style.zoom.px(n);
    let stated = |of: Option<Au>| of.unwrap_or(k(THUMB)).max(px(1));
    slot.style.thumb.map_or((k(THUMB), k(THUMB)), |t| {
        (stated(t.width), stated(t.height))
    })
}

/// The thousandth of its way that a point across a range on the screen is at.
#[must_use]
pub fn range_at(slot: &Slot, x: Au) -> u32 {
    let (thumb, _) = thumb_size(slot);
    let travel = i64::from((slot.content.width - thumb).to_nearest_px().max(1));
    let from = i64::from((x - slot.content.x - thumb / 2).to_nearest_px());
    u32::try_from((from.clamp(0, travel) * 1000 + travel / 2) / travel).unwrap_or(0)
}

const GOOD: Color = rgb(0x2f, 0x9e, 0x5b);
const FAIR: Color = rgb(0xe0, 0xa1, 0x00);
const POOR: Color = rgb(0xd0, 0x45, 0x3a);

/// A page that takes the look of one away gives it a background of its own, and is
/// still to be told how full it is.
fn draw_bar(list: &mut DisplayList, slot: &Slot, bar: Bar) {
    let k = |n| slot.style.zoom.px(n);
    let c = slot.content;
    let height = if slot.style.native {
        c.height.min(k(8))
    } else {
        c.height
    };
    let track = Rect {
        y: c.y + centred(c.height, height),
        height,
        ..c
    };
    let round = |rect: Rect| soft(rect, k(4));
    if slot.style.native {
        fill(list, round(track), FAINT);
    }
    let is_round = slot.round > Au(0);
    if is_round {
        let shape = circular(c, slot.round);
        list.push(Item::PushRoundedClip { shape });
    }
    if let Some(part) = &slot.style.track {
        draw_part(list, track, part);
    }
    let of = |thousandths: u16| {
        let w = i64::from(track.width.to_nearest_px()) * i64::from(thousandths);
        // Something of what there is always shows.
        let least = i32::from(thousandths > 0);
        px(i32::try_from((w + 500) / 1000).unwrap_or(0).max(least))
    };
    let done = match bar.full {
        Some(full) => {
            let width = of(full);
            let from_right = slot.text.rtl.then_some(track.width - width);
            Rect {
                x: track.x + from_right.unwrap_or(Au(0)),
                width,
                ..track
            }
        }
        None => Rect {
            x: track.x + of(350),
            width: of(300),
            ..track
        },
    };
    let tone = match bar.tone {
        Tone::Plain => accent(slot).0,
        Tone::Good => GOOD,
        Tone::Fair => FAIR,
        Tone::Poor => POOR,
    };
    match &slot.style.thumb {
        Some(part) if !matches!(bar.tone, Tone::Fair | Tone::Poor) => {
            draw_part(list, done, part);
        }
        _ => fill(list, round(done), tone),
    }
    if is_round {
        list.push(Item::PopClip);
    }
}

/// `rect` with corners that are so round, or as round as there is room for.
fn circular(rect: Rect, radius: Au) -> RoundedRect {
    let radius = radius.min(rect.width / 2).min(rect.height / 2);
    let corner = Corner {
        rx: radius,
        ry: radius,
        shape: CornerShape::ROUND,
    };
    RoundedRect::new(rect, [corner; 4])
}

/// The thumb or the track of a range, as the page has it.
fn draw_part(list: &mut DisplayList, rect: Rect, part: &Part) {
    let shape = circular(rect, part.radius);
    fill(list, shape, color(part.background));
    let (width, ink) = part.border;
    if width > Au(0) {
        list.push(Item::RoundedBorder {
            shape,
            sides: sides(width, color(ink)),
        });
    }
}

fn draw_range(list: &mut DisplayList, slot: &Slot, control: &Control) {
    let k = |n| slot.style.zoom.px(n);
    let c = slot.content;
    let (wide, high) = thumb_size(slot);
    let travel = (c.width - wide).max(Au(0));
    let far = i64::from(travel.to_nearest_px()) * i64::from(control.permille()) / 1000;
    let far = px(i32::try_from(far).unwrap_or(0));
    let on = if control.disabled {
        FAINT
    } else {
        accent(slot).0
    };
    // The thumb is in the track, at its top, and the track in the middle of the range.
    let mut top = c.y + centred(c.height, high);
    if let Some(part) = &slot.style.track {
        let height = part.height.unwrap_or(high);
        let track = Rect {
            y: c.y + centred(c.height, height) + part.margin_top,
            width: part.width.unwrap_or(c.width),
            height,
            ..c
        };
        draw_part(list, track, part);
        if slot.style.thumb.is_some() {
            top = track.y + part.border.0;
        }
    } else if slot.style.native {
        let track = Rect {
            y: c.y + centred(c.height, k(4)),
            height: k(4),
            ..c
        };
        fill(list, soft(track, k(2)), FAINT);
        let done = Rect {
            width: far + wide / 2,
            ..track
        };
        fill(list, soft(done, k(2)), on);
    }
    let thumb = Rect {
        x: c.x + far,
        y: top,
        width: wide,
        height: high,
    };
    match &slot.style.thumb {
        Some(part) => {
            let y = thumb.y + part.margin_top;
            draw_part(list, Rect { y, ..thumb }, part);
        }
        None => fill(list, soft(thumb, k(6)), on),
    }
}

fn draw_list(list: &mut DisplayList, slot: &Slot, control: &Control, look: &Look, ink: Color) {
    let k = |n| slot.style.zoom.px(n);
    let (c, height) = (slot.content, slot.row_height());
    list.push(Item::PushClip { rect: c });
    let rows = control.rows();
    let mut top = c.y - look.scroll.1;
    for row in &rows {
        let next = top + height;
        if next > c.y && top < c.y + c.height {
            let rect = Rect {
                y: top,
                height,
                ..c
            };
            row_text(list, row, (&slot.text, k(14)), rect, ink, |list, chosen| {
                if chosen {
                    fill(list, soft(rect, k(4)), CHOSEN);
                }
            });
        }
        top = next;
    }
    let whole = height * i32::try_from(rows.len()).unwrap_or(i32::MAX);
    bar(list, c, whole, look.scroll.1, slot.style.zoom);
    list.push(Item::PopClip);
}

fn row_text(
    list: &mut DisplayList,
    row: &Row<'_>,
    (style, deep): (&TextStyle, Au),
    rect: Rect,
    ink: Color,
    back: impl FnOnce(&mut DisplayList, bool),
) {
    let (text, dx, ink) = match row {
        Row::Group(l) => (*l, Au(0), MUTED),
        Row::Choice(_, o) => (
            o.label.as_str(),
            if o.group.is_some() { deep } else { Au(0) },
            if o.disabled { FAINT } else { ink },
        ),
    };
    back(list, matches!(row, Row::Choice(_, o) if o.selected));
    let rect = Rect {
        x: rect.x + dx,
        width: (rect.width - dx).max(Au(0)),
        ..rect
    };
    label(list, text, style, rect, ink);
}

/// A surface of ours over the page: soft corners, a hairline and one soft shadow.
fn panel(list: &mut DisplayList, rect: Rect, zoom: Zoom) {
    let radius = zoom.px(10);
    let shape = soft(rect, radius);
    let below = Rect {
        y: rect.y + zoom.px(4),
        ..rect
    };
    list.push(Item::Shadow {
        shape: soft(below, radius),
        edge: shape,
        blur: zoom.px(18),
        color: Color {
            r: 0,
            g: 0,
            b: 0,
            a: 70,
        },
        inset: false,
    });
    fill(list, shape, PAPER);
    list.push(Item::RoundedBorder {
        shape,
        sides: sides(zoom.px(1), FAINT),
    });
}

/// Draw the options of a menu popped up in `rect`, scrolled down `first` rows, with
/// option `at` marked as the one that would be taken.
pub fn draw_menu(
    list: &mut DisplayList,
    rect: Rect,
    slot: &Slot,
    control: &Control,
    first: usize,
    at: Option<usize>,
) {
    let k = |n| slot.style.zoom.px(n);
    panel(list, rect, slot.style.zoom);
    let rows = control.rows();
    let mut top = rect.y + k(ROW_PAD);
    let bottom = rect.y + rect.height - k(ROW_PAD);
    let mut style = slot.text;
    style.size = style.size.max(k(12)).min(k(18));
    style.align = if style.rtl { Align::Right } else { Align::Left };
    style.line_height = k(ROW);
    for row in rows.iter().skip(first) {
        if top + k(ROW) > bottom {
            break;
        }
        let line = Rect {
            x: rect.x + k(5),
            y: top,
            width: rect.width - k(10),
            height: k(ROW),
        };
        if matches!(row, Row::Choice(i, _) if Some(*i) == at) {
            fill(list, soft(line, k(6)), CHOSEN);
        }
        let words = Rect {
            x: line.x + k(9),
            width: (line.width - k(18)).max(Au(0)),
            ..line
        };
        row_text(list, row, (&style, k(14)), words, INK, |_, _| {});
        top += k(ROW);
    }
    let whole = k(ROW) * i32::try_from(rows.len()).unwrap_or(i32::MAX);
    let room = Rect {
        y: rect.y + k(ROW_PAD),
        height: bottom - rect.y - k(ROW_PAD),
        width: rect.width - k(2),
        ..rect
    };
    let done = k(ROW) * i32::try_from(first).unwrap_or(0);
    bar(list, room, whole, done, slot.style.zoom);
}

/// How a part of a calendar looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// The arrows to what is before and after.
    Back,
    On,
    /// What shows, at the top.
    Title,
    /// The name of a day of the week.
    Name,
    Day,
    /// A day of the month before or after.
    Beside,
    /// One that the page doesn't take.
    Off,
    /// The one the field holds.
    Held,
    /// The one that Enter would take.
    Marked,
    /// The week the field holds.
    Row,
    /// Words to press.
    Link,
    /// A colour, and whether Enter would take it.
    Swatch([u8; 3], bool),
}

/// A part of a calendar: where, what it says, and how it looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub rect: Rect,
    pub text: String,
    pub face: Face,
}

/// The colour that a field for one holds.
#[must_use]
pub fn rgb_of(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().strip_prefix('#').filter(|h| h.len() == 6)?;
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

/// A piece of a colour, with an edge that shows a white one on white.
fn draw_swatch(list: &mut DisplayList, rect: Rect, of: Color, round: Au) {
    fill(list, soft(rect, round), FAINT);
    fill(list, soft(inset(rect, px(1)), round - px(1)), of);
}

/// Draw a calendar popped up in `rect`.
pub fn draw_calendar<'a>(
    list: &mut DisplayList,
    rect: Rect,
    slot: &Slot,
    tiles: impl Iterator<Item = &'a Tile>,
) {
    let k = |n| slot.style.zoom.px(n);
    panel(list, rect, slot.style.zoom);
    let mut style = TextStyle::initial();
    style.font = px_layout::text::resolve_font(["Noto Sans"]);
    style.line_height = k(20);
    style.align = Align::Center;
    for t in tiles {
        if let Face::Swatch([r, g, b], marked) = t.face {
            if marked {
                fill(list, soft(t.rect, k(6)), INK);
                fill(list, soft(inset(t.rect, k(2)), k(4)), PAPER);
            }
            draw_swatch(list, inset(t.rect, k(3)), Color { r, g, b, a: 255 }, k(3));
            continue;
        }
        let back = match t.face {
            Face::Held => Some(ACCENT),
            Face::Marked => Some(CHOSEN),
            Face::Row => Some(DULL),
            _ => None,
        };
        if let Some(c) = back {
            fill(list, soft(inset(t.rect, k(1)), k(8)), c);
        }
        let arrow = match t.face {
            Face::Back => Some(BACK),
            Face::On => Some(ON),
            _ => None,
        };
        if let Some(path) = arrow {
            let size = k(12);
            let rect = Rect {
                x: t.rect.x + centred(t.rect.width, size),
                y: t.rect.y + centred(t.rect.height, size),
                width: size,
                height: size,
            };
            mark(list, path, rect, INK);
        }
        style.size = match t.face {
            Face::Name => k(11),
            Face::Title => k(14),
            _ => k(13),
        };
        let ink = match t.face {
            Face::Held => PAPER,
            Face::Name | Face::Beside => MUTED,
            Face::Off => FAINT,
            Face::Link => ACCENT,
            _ => INK,
        };
        if !t.text.is_empty() {
            label(list, &t.text, &style, t.rect, ink);
        }
    }
}

/// How big the words of a note over the page are, padding included.
const NOTE_PAD: (i32, i32) = (12, 8);

/// A line or two of words at the bottom of `view`, as large as `zoom` makes them.
pub fn draw_words(list: &mut DisplayList, view: Rect, words: &str, zoom: Zoom) {
    let px = |n| zoom.px(n);
    let mut style = TextStyle::initial();
    style.font = px_layout::text::resolve_font(["Noto Sans"]);
    style.size = px(13);
    style.line_height = px(18);
    style.breaking.white_space = px_layout::control::WRAPS;
    let (dx, dy) = (px(NOTE_PAD.0), px(NOTE_PAD.1));
    let most = (view.width - px(16) - dx - dx).max(px(40)).min(px(420));
    let text = FieldText::new(words, style, most);
    let (width, height) = (text.width + dx + dx, text.height() + dy + dy);
    let rect = Rect {
        x: view.x + centred(view.width, width),
        y: view.y + view.height - height - px(20),
        width,
        height,
    };
    panel(list, rect, zoom);
    lines(list, &text, &style, (rect.x + dx, rect.y + dy), rect, INK);
}

/// A line or two of words about a control, in a panel under it that stays within `view`.
/// Returns where it went.
pub fn draw_note(list: &mut DisplayList, slot: &Slot, view: Rect, words: &str) -> Rect {
    let px = |n| slot.style.zoom.px(n);
    let mut style = slot.text;
    style.size = px(13);
    style.line_height = px(18);
    style.align = Align::Left;
    let (dx, dy) = (px(NOTE_PAD.0), px(NOTE_PAD.1));
    let most = (view.width - px(16) - dx - dx).max(px(40)).min(px(320));
    // Laid out as a field of many lines is: it wraps.
    style.breaking.white_space = px_layout::control::WRAPS;
    let text = FieldText::new(words, style, most);
    let (width, height) = (text.width + dx + dx, text.height() + dy + dy);
    let below = slot.frame.y + slot.frame.height + px(6);
    let y = if below + height > view.y + view.height {
        (slot.frame.y - px(6) - height).max(view.y)
    } else {
        below
    };
    let x = slot
        .frame
        .x
        .min(view.x + view.width - px(8) - width)
        .max(view.x + px(8));
    let rect = Rect {
        x,
        y,
        width,
        height,
    };
    panel(list, rect, slot.style.zoom);
    lines(list, &text, &style, (x + dx, y + dy), rect, INK);
    rect
}
