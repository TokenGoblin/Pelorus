use std::collections::VecDeque;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use px_paint::raster::Canvas;
use px_ui::chrome::PlatformConfig;
use px_ui::geom::{Point, Rect, Scale, Size};
use px_ui::input::{
    Button, CursorShape, Event, KeyEvent, PointerEvent, PointerKind, Preedit, ResizeEdge, Stroke,
    WheelEvent, WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::tell::Told;

use super::conn::{Conn, RawEvent, Wait};
use super::discover::Auth;
use super::drop;
use super::keys::{self, KeyMap};
use super::proto::{self, Reader};
use crate::bus::atspi::Shared;
use crate::bus::ibus::{self, Came, Method};
use crate::{Display, DisplayError, DisplayEvent, Mask, WindowKind, WindowOptions, WindowShape};

/// Logical pixels one wheel detent scrolls.
const WHEEL_NOTCH_PX: i32 = px_ui::input::NOTCH;

/// Largest clipboard payload accepted from another client, in bytes. A larger
/// one (or an INCR transfer) is dropped rather than truncated.
const MAX_CLIPBOARD: u32 = 1 << 20;
/// The most of the desktop's resources that is read, in words of four bytes.
const MAX_RESOURCES: u32 = 1 << 16;

const ATOM_NAMES: [&str; 26] = [
    "WM_PROTOCOLS",
    "WM_DELETE_WINDOW",
    "_NET_WM_NAME",
    "UTF8_STRING",
    "CLIPBOARD",
    "TARGETS",
    "_MOTIF_WM_HINTS",
    "WM_CHANGE_STATE",
    "_NET_WM_STATE",
    "_NET_WM_STATE_MAXIMIZED_VERT",
    "_NET_WM_STATE_MAXIMIZED_HORZ",
    "PX_SELECTION",
    "INCR",
    "TEXT",
    // Compositing manager selection of screen 0 (EWMH): owned = a compositor runs.
    "_NET_WM_CM_S0",
    "_NET_WM_WINDOW_TYPE",
    "_NET_WM_WINDOW_TYPE_DIALOG",
    "_NET_WM_WINDOW_TYPE_POPUP_MENU",
    "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU",
    "_NET_WM_WINDOW_TYPE_TOOLTIP",
    "_NET_WM_WINDOW_TYPE_NORMAL",
    "_NET_WM_STATE_FULLSCREEN",
    "_NET_WM_MOVERESIZE",
    "_NET_WM_ICON",
    "_PX_USED",
    "_NET_ACTIVE_WINDOW",
];

/// How the window outline is realised on this display. Chosen once, at creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeMode {
    /// No outline requested (or no way to realise one): a plain rectangle.
    Rect,
    /// A compositor is running: a 32-bit ARGB visual with premultiplied
    /// per-pixel alpha. Anti-aliased.
    Argb,
    /// No compositor: the core-protocol SHAPE extension clips the window to the
    /// squircle thresholded at half coverage. Aliased edges (the documented
    /// fallback).
    ShapeExt,
    /// No compositor and no SHAPE: the window stays a rectangle; input in the
    /// transparent corners is still discarded in software.
    Software,
}

impl ShapeMode {
    /// Only `Argb` has anti-aliased edges; `ShapeExt` is aliased and `Software`
    /// and `Rect` are rectangles (docs/backlog.md tracks closing those gaps).
    pub fn is_antialiased(self) -> bool {
        self == ShapeMode::Argb
    }
}

#[derive(Clone, Copy)]
struct Atoms {
    wm_protocols: u32,
    delete: u32,
    net_wm_name: u32,
    utf8: u32,
    clipboard: u32,
    targets: u32,
    motif: u32,
    change_state: u32,
    net_wm_state: u32,
    max_vert: u32,
    max_horz: u32,
    prop: u32,
    incr: u32,
    text: u32,
    cm_s0: u32,
    wtype: u32,
    wt_dialog: u32,
    wt_popup_menu: u32,
    wt_dropdown: u32,
    wt_tooltip: u32,
    wt_normal: u32,
    full_screen: u32,
    move_resize: u32,
    icon: u32,
    used: u32,
    active: u32,
    dnd: drop::Names,
}

/// A key that an input method was asked of.
struct Asked {
    key: proto::InputEv,
    is_down: bool,
    number: u32,
    /// Whether it took it, once it has said.
    took: Option<bool>,
    since: Instant,
}

/// How long an input method may take to say whether it takes a key.
const PATIENCE: Duration = Duration::from_millis(800);

pub struct X11Window {
    conn: Conn,
    wid: u32,
    gc: u32,
    depth: u8,
    kind: WindowKind,
    mode: ShapeMode,
    shape: Option<WindowShape>,
    /// It covers the screen, and has no corners there.
    full_screen: bool,
    /// So does one that is as large as the desktop lets it be.
    maximised: bool,
    /// The last press: where on the screen, and with which button.
    pressed: ((i16, i16), u8),
    twice: crate::Twice,
    /// Outline coverage at the current size.
    mask: Mask,
    /// Major opcode of the SHAPE extension, when the server has it.
    shape_major: Option<u8>,
    /// The last pointer position was inside the outline.
    pointer_inside: bool,
    /// In pixels of the screen, as all is here but what is said of the pointer.
    size: Size,
    /// What the reader has set their desktop to when the window was opened.
    scale: Scale,
    atoms: Atoms,
    keymap: KeyMap,
    /// Default, text, pointer.
    /// Those of [`GLYPHS`].
    cursors: [u32; GLYPHS.len()],
    out: VecDeque<DisplayEvent>,
    /// What is dragged over the window from another program.
    held: drop::Held,
    clip: Option<String>,
    tried_string: bool,
    failed: Option<DisplayError>,
    /// What programs that read the window to somebody are told (ADR 101).
    told: Option<Arc<Shared>>,
    /// The reader's input method, if they have one (ADR 102).
    method: Option<Arc<Method>>,
    /// The keys that it has been asked of, in order.
    asked: VecDeque<Asked>,
    /// It has not answered in time, and is not asked again before something else is typed in.
    is_late: bool,
    is_composing: bool,
    /// The window has the keyboard, something in it is typed in, and where in logical pixels.
    is_focused: bool,
    is_typed_in: bool,
    caret: Rect,
    /// A key that was let go, until it is known whether it only repeats.
    released: Option<proto::InputEv>,
    /// The last key that was pressed, for as long as it is held.
    held_key: Option<u8>,
    /// An accent that was typed, until its letter is.
    typing: keys::Typing,
}

impl X11Window {
    /// Open a window on a connected stream. The stream and the cookie come from
    /// the broker (or [`super::discover::open`] in tools and the demo).
    pub fn connect(
        stream: UnixStream,
        auth: &Auth,
        opts: &WindowOptions,
    ) -> Result<X11Window, DisplayError> {
        let mut conn = Conn::connect(stream, auth)?;
        let s = conn.setup.clone();
        let fmt_ok = s.formats.iter().any(|&(d, bpp, _)| d == 24 && bpp == 32);
        if !s.image_byte_order_lsb || s.root_depth != 24 || !fmt_ok {
            return Err(DisplayError::Connect(format!(
                "unsupported display: need depth 24, 32 bits per pixel, LSB first \
                 (root depth {}, lsb {})",
                s.root_depth, s.image_byte_order_lsb
            )));
        }
        let (w, h) = match (u16::try_from(opts.width), u16::try_from(opts.height)) {
            (Ok(w), Ok(h)) if w > 0 && h > 0 => (w, h),
            _ => return Err(DisplayError::Connect("window size out of range".into())),
        };
        let scale = scale_of(&mut conn, s.root);
        let on_screen = |v: u16| u16::try_from(i32::from(v) * scale).unwrap_or(v);
        let (w, h) = (on_screen(w), on_screen(h));

        let atoms = intern_all(&mut conn)?;
        let keymap = fetch_keymap(&mut conn)?;
        enable_big_requests(&mut conn);

        let wid = conn.alloc_id()?;
        let gc = conn.alloc_id()?;
        let mask = proto::MASK_KEY_PRESS
            | proto::MASK_KEY_RELEASE
            | proto::MASK_BUTTON_PRESS
            | proto::MASK_BUTTON_RELEASE
            | proto::MASK_POINTER_MOTION
            | proto::MASK_LEAVE
            | proto::MASK_EXPOSURE
            | proto::MASK_STRUCTURE_NOTIFY
            | proto::MASK_FOCUS_CHANGE
            | proto::MASK_PROPERTY_CHANGE;

        // Pick how the outline is realised (see `ShapeMode`).
        let shape_major = if opts.shape.is_some() {
            query_major(&mut conn, "SHAPE")
        } else {
            None
        };
        let compositor = opts.shape.is_some() && compositor_running(&mut conn, atoms.cm_s0);
        let argb = if compositor { s.argb_visual() } else { None };
        let mode = match (opts.shape, argb, shape_major) {
            (None, ..) => ShapeMode::Rect,
            (Some(_), Some(_), _) => ShapeMode::Argb,
            (Some(_), None, Some(_)) => ShapeMode::ShapeExt,
            (Some(_), None, None) => ShapeMode::Software,
        };
        // A rectangular window is never chosen silently: say so once.
        if mode == ShapeMode::Software {
            eprintln!(
                "px-display: no compositor and no SHAPE extension: this window stays a \
                 rectangle (corner input is still discarded)"
            );
        }
        let (depth, visual, colormap) = match argb {
            Some(v) if mode == ShapeMode::Argb => {
                let cmap = conn.alloc_id()?;
                conn.send(proto::create_colormap(cmap, s.root, v.id))?;
                (32u8, v.id, Some(cmap))
            }
            _ => (24u8, s.root_visual, None),
        };
        let (px, py) = opts.position.map_or((0, 0), |(x, y)| {
            (i16::try_from(x).unwrap_or(0), i16::try_from(y).unwrap_or(0))
        });
        conn.send(proto::create_window(&proto::NewWindow {
            wid,
            parent: s.root,
            depth,
            visual,
            pos: (px, py),
            size: (w, h),
            event_mask: mask,
            override_redirect: opts.kind.is_transient(),
            colormap,
        }))?;
        conn.send(proto::create_gc(gc, wid))?;

        // Files can be dragged here.
        if opts.kind == WindowKind::Main {
            conn.send(proto::change_property(
                wid,
                atoms.dnd.aware,
                proto::ATOM_ATOM,
                32,
                1,
                &proto::words_le(&[drop::VERSION]),
            ))?;
        }

        // Title, class, close protocol.
        let ascii: String = opts
            .title
            .chars()
            .map(|c| if c.is_ascii() { c } else { '?' })
            .collect();
        conn.send(proto::change_property(
            wid,
            proto::ATOM_WM_NAME,
            proto::ATOM_STRING,
            8,
            ascii.len() as u32,
            ascii.as_bytes(),
        ))?;
        conn.send(proto::change_property(
            wid,
            atoms.net_wm_name,
            atoms.utf8,
            8,
            opts.title.len() as u32,
            opts.title.as_bytes(),
        ))?;
        conn.send(proto::change_property(
            wid,
            proto::ATOM_WM_CLASS,
            proto::ATOM_STRING,
            8,
            6,
            b"px\0Px\0",
        ))?;
        conn.send(proto::change_property(
            wid,
            atoms.wm_protocols,
            proto::ATOM_ATOM,
            32,
            1,
            &proto::words_le(&[atoms.delete]),
        ))?;
        // EWMH window type, for managed windows and compositors alike.
        let wtype = match opts.kind {
            WindowKind::Main => atoms.wt_normal,
            WindowKind::Dialog => atoms.wt_dialog,
            WindowKind::Popup => atoms.wt_dropdown,
            WindowKind::Menu => atoms.wt_popup_menu,
            WindowKind::Tooltip => atoms.wt_tooltip,
        };
        if wtype != 0 {
            conn.send(proto::change_property(
                wid,
                atoms.wtype,
                proto::ATOM_ATOM,
                32,
                1,
                &proto::words_le(&[wtype]),
            ))?;
        }
        // A shaped window draws its own outline: the window manager's frame
        // would be a rectangle around a squircle.
        if opts.frameless || opts.shape.is_some() {
            // _MOTIF_WM_HINTS: flags = decorations, decorations = none.
            conn.send(proto::change_property(
                wid,
                atoms.motif,
                atoms.motif,
                32,
                5,
                &proto::words_le(&[2, 0, 0, 0, 0]),
            ))?;
        }

        let font = conn.alloc_id()?;
        conn.send(proto::open_font(font, "cursor"))?;
        let mut cursors = [0u32; GLYPHS.len()];
        for (slot, glyph) in cursors.iter_mut().zip(GLYPHS) {
            let id = conn.alloc_id()?;
            conn.send(proto::create_glyph_cursor(id, font, glyph))?;
            *slot = id;
        }
        let mask = match opts.shape {
            Some(sh) => scaled(sh, scale).mask(u32::from(w), u32::from(h)),
            None => Mask::full(u32::from(w), u32::from(h)),
        };
        apply_shape(&mut conn, wid, mode, shape_major, opts.kind, &mask)?;
        conn.send(proto::map_window(wid))?;
        conn.sync()?;

        Ok(X11Window {
            conn,
            wid,
            gc,
            depth,
            kind: opts.kind,
            mode,
            shape: opts.shape,
            full_screen: false,
            maximised: false,
            pressed: ((0, 0), 1),
            twice: crate::Twice::default(),
            mask,
            shape_major,
            pointer_inside: true,
            size: Size::new(i32::from(w), i32::from(h)),
            scale,
            atoms,
            keymap,
            cursors,
            out: VecDeque::new(),
            clip: None,
            tried_string: false,
            failed: None,
            released: None,
            held_key: None,
            typing: keys::Typing::default(),
            told: None,
            method: None,
            asked: VecDeque::new(),
            is_late: false,
            is_composing: false,
            is_focused: false,
            is_typed_in: false,
            caret: Rect::default(),
            held: drop::Held::default(),
        })
    }

    /// Meet what the reader has on their desktop besides: programs that read windows to
    /// somebody, or use them for somebody (ADR 101), and an input method (ADR 102). Both are
    /// asked for on the bus of the session, by a line of its own for each. Their threads
    /// `wake` this one ([`X11Window::waker`]). Without them the window is as it is.
    pub fn join(
        &mut self,
        name: &str,
        [read, keys]: [UnixStream; 2],
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        let shared = Shared::new(name, Arc::clone(&wake));
        shared.begin(read);
        self.told = Some(shared);
        let method = Method::new(wake);
        method.begin(keys);
        self.method = Some(method);
    }

    /// What makes this window look up from any thread. `waking` is another connection to the
    /// display.
    #[must_use]
    pub fn waker(&self, waking: (UnixStream, Auth)) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let conn = Conn::connect(waking.0, &waking.1).ok()?;
        let (conn, wid, used) = (Mutex::new(conn), self.wid, self.atoms.used);
        let wake = move || {
            let mut conn = conn.lock().unwrap_or_else(PoisonError::into_inner);
            // What the server says to all is not for this one.
            let _ = conn.fill(Wait::Poll).and_then(|_| conn.drain_buffered());
            conn.events.clear();
            conn.errors.clear();
            let event = proto::client_message_event(wid, used, [0; 5]);
            let _ = conn.send(proto::send_event(wid, 0, &event));
        };
        Some(Arc::new(wake))
    }

    /// What an input method has said, and what comes of it for the keys that it was asked of.
    fn hear_method(&mut self) {
        let Some(method) = self.method.clone() else {
            return;
        };
        for came in method.take() {
            match came {
                Came::Answer(number, took) => {
                    let mut asked = self.asked.iter_mut();
                    if let Some(one) = asked.find(|a| a.number == number) {
                        one.took = Some(took);
                    }
                    self.go_on_with_keys(false);
                }
                Came::Words(words) => {
                    self.compose(None);
                    self.out.push_back(DisplayEvent::Ui(Event::Text(words)));
                }
                Came::Composing(words) => self.compose(words),
                Came::Key(sym, code, state) => {
                    let (is_down, state) = (state & ibus::LET_GO == 0, state as u16);
                    let e = proto::InputEv {
                        detail: u8::try_from(code.saturating_add(8)).unwrap_or(0),
                        state,
                        ..proto::InputEv::default()
                    };
                    // Only the one that it was asked of: it types nothing by itself.
                    if self.keymap.keysym(e.detail, state) == Some(sym) {
                        self.key(e, is_down);
                    }
                }
                Came::Gone => {
                    self.compose(None);
                    self.go_on_with_keys(true);
                }
            }
        }
    }

    fn compose(&mut self, words: Option<String>) {
        if self.is_composing || words.is_some() {
            self.is_composing = words.is_some();
            let words = words.map(|text| Preedit { text });
            self.out.push_back(DisplayEvent::Ui(Event::Preedit(words)));
        }
    }

    /// Do what the keys do that were asked of the input method and that it did not take, in the
    /// order that they were pressed, up to the first that it has not said anything of. Or all,
    /// when it will not say.
    fn go_on_with_keys(&mut self, all: bool) {
        while let Some(one) = self.asked.front()
            && (all || one.took.is_some())
        {
            let Some(one) = self.asked.pop_front() else {
                return;
            };
            if one.took != Some(true) {
                self.key(one.key, one.is_down);
            }
        }
    }

    /// A key was pressed or let go. The input method has it first, if there is one.
    fn key_or_ask(&mut self, e: proto::InputEv, is_down: bool) {
        let method = self.method.as_ref().filter(|_| !self.is_late);
        let number = method.and_then(|method| {
            let sym = self.keymap.keysym(e.detail, e.state)?;
            let state = u32::from(e.state) | if is_down { 0 } else { ibus::LET_GO };
            let code = u32::from(e.detail.saturating_sub(8));
            method.ask(sym, code, state)
        });
        if number.is_none() && self.asked.is_empty() {
            return self.key(e, is_down);
        }
        self.asked.push_back(Asked {
            key: e,
            is_down,
            number: number.unwrap_or(0),
            // One that is not asked of waits for those before it.
            took: number.is_none().then_some(false),
            since: Instant::now(),
        });
    }

    fn key(&mut self, e: proto::InputEv, is_down: bool) {
        if !is_down {
            return self.key_up(e);
        }
        let known = self.keymap.key(e.detail, e.state);
        // One that is held for the next does not end that this one repeats.
        let repeats = !known.is_some_and(|(key, _)| key.is_modifier())
            && self.held_key.replace(e.detail) == Some(e.detail);
        if let Some((key, stroke)) = known {
            let stroke = Stroke { repeats, ..stroke };
            let key = KeyEvent::with(key, keys::held_with(key, e.state, true)).by(stroke);
            self.out.push_back(DisplayEvent::Ui(Event::Key(key)));
        }
        let sym = self.keymap.keysym(e.detail, e.state);
        if let Some(t) = sym.and_then(|sym| self.typing.text_of(sym, e.state)) {
            self.out.push_back(DisplayEvent::Ui(Event::Text(t)));
        }
    }

    /// Say where it is typed, and whether it is.
    fn tell_method(&mut self) -> Result<(), DisplayError> {
        let Some(method) = self.method.clone() else {
            return Ok(());
        };
        let on = self.is_focused && self.is_typed_in;
        if !on {
            self.is_late = false;
        }
        method.is_on(on);
        if on {
            let (x, y) = self.corner()?;
            let r = self.scale.rect(self.caret);
            let r = Rect::new(r.x + i32::from(x), r.y + i32::from(y), r.w, r.h);
            method.is_at(r);
        } else {
            self.compose(None);
        }
        Ok(())
    }

    /// Say where on the screen the window is, to those who have asked what is in it.
    fn say_where(&mut self) -> Result<(), DisplayError> {
        let Some(told) = self.told.clone().filter(|t| t.is_asked()) else {
            return Ok(());
        };
        let (x, y) = self.corner()?;
        told.is_at((i32::from(x), i32::from(y)));
        Ok(())
    }

    /// Where the window is on the screen. Asked for each time, since it is moved by others.
    fn corner(&mut self) -> Result<(i16, i16), DisplayError> {
        let root = self.conn.setup.root;
        let ask = proto::translate_coordinates(self.wid, root, 0, 0);
        let both = self.conn.round_trip(ask)?.u32_at(12).unwrap_or(0);
        Ok((both as i16, (both >> 16) as i16))
    }

    /// X errors the server reported for requests nobody waited on. Draining
    /// them is how a test (or a log line) learns a `PutImage` was rejected.
    pub fn take_errors(&mut self) -> Vec<super::conn::XError> {
        std::mem::take(&mut self.conn.errors)
    }

    /// Wait until the server has processed everything sent so far.
    pub fn sync(&mut self) -> Result<(), DisplayError> {
        self.conn.sync()
    }

    /// Read back window pixels as B,G,R,X rows (tests, screenshots).
    pub fn get_image(&mut self, rect: Rect) -> Result<Vec<u8>, DisplayError> {
        self.get_drawable_image(self.wid, rect)
    }

    /// Read back root-window pixels (B,G,R,X rows): a screenshot of what is on
    /// screen, composited if a compositor runs (tests, docs/brand screenshots).
    pub fn get_root_image(&mut self, rect: Rect) -> Result<Vec<u8>, DisplayError> {
        let root = self.conn.setup.root;
        self.get_drawable_image(root, rect)
    }

    fn get_drawable_image(&mut self, drawable: u32, rect: Rect) -> Result<Vec<u8>, DisplayError> {
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            i16::try_from(rect.x),
            i16::try_from(rect.y),
            u16::try_from(rect.w),
            u16::try_from(rect.h),
        ) else {
            return Err(DisplayError::Protocol("rectangle out of range".into()));
        };
        let r = self.conn.round_trip(
            proto::Req::new(73, 2)
                .u32(drawable)
                .i16(x)
                .i16(y)
                .u16(w)
                .u16(h)
                .u32(u32::MAX),
        )?;
        Ok(r.data_from(32).to_vec())
    }

    pub fn window_id(&self) -> u32 {
        self.wid
    }

    fn note(&mut self, r: Result<(), DisplayError>) {
        if let Err(e) = r
            && self.failed.is_none()
        {
            self.failed = Some(e);
        }
    }

    // -- events ----------------------------------------------------------------------

    fn key_up(&mut self, e: proto::InputEv) {
        if self.held_key == Some(e.detail) {
            self.held_key = None;
        }
        if let Some((key, stroke)) = self.keymap.key(e.detail, e.state) {
            let key = KeyEvent::with(key, keys::held_with(key, e.state, false)).by(stroke);
            self.out.push_back(DisplayEvent::Ui(Event::KeyUp(key)));
        }
    }

    fn handle(&mut self, ev: RawEvent) -> Result<(), DisplayError> {
        let raw = &ev.raw;
        let r = Reader::new(raw);
        if let Some(up) = self.released.take() {
            // A key that repeats is let go and pressed again at the same moment.
            let e = proto::input_event(raw);
            let repeats = ev.code == proto::EV_KEY_PRESS;
            if !(repeats && (e.detail, e.time) == (up.detail, up.time)) {
                self.key_or_ask(up, false);
            }
        }
        match ev.code {
            proto::EV_KEY_RELEASE => self.released = Some(proto::input_event(raw)),
            proto::EV_KEY_PRESS => {
                let e = proto::input_event(raw);
                self.key_or_ask(e, true);
            }
            proto::EV_BUTTON_PRESS | proto::EV_BUTTON_RELEASE => {
                let e = proto::input_event(raw);
                let button = match e.detail {
                    1 => Button::Primary,
                    2 => Button::Middle,
                    3 => Button::Secondary,
                    4..=7 => {
                        // Wheel: one press per detent (the release is ignored).
                        if ev.code == proto::EV_BUTTON_PRESS {
                            // Up, down, left and right.
                            let (dx, dy) = match e.detail {
                                4 => (0, -WHEEL_NOTCH_PX),
                                5 => (0, WHEEL_NOTCH_PX),
                                6 => (-WHEEL_NOTCH_PX, 0),
                                _ => (WHEEL_NOTCH_PX, 0),
                            };
                            let (x, y) = self.logical(e.x, e.y);
                            let mut w = WheelEvent::new(x, y, dx, dy);
                            w.mods = keys::modifiers(e.state);
                            self.out.push_back(DisplayEvent::Ui(Event::Wheel(w)));
                        }
                        return Ok(());
                    }
                    _ => return Ok(()), // extra buttons: no event
                };
                let kind = if ev.code == proto::EV_BUTTON_PRESS {
                    self.pressed = (e.root, e.detail);
                    PointerKind::Down(button)
                } else {
                    PointerKind::Up(button)
                };
                self.pointer(e.x, e.y, kind, e.state);
            }
            proto::EV_MOTION => {
                let e = proto::input_event(raw);
                self.pointer(e.x, e.y, PointerKind::Move, e.state);
            }
            proto::EV_LEAVE => {
                let e = proto::input_event(raw);
                if e.mode == 0 {
                    self.pointer(e.x, e.y, PointerKind::Leave, e.state);
                }
            }
            proto::EV_FOCUS_IN | proto::EV_FOCUS_OUT => {
                let mode = r.u8_at(8).unwrap_or(0);
                let detail = r.u8_at(1).unwrap_or(0);
                // Normal or WhileGrabbed, and not a pointer-only notification.
                if matches!(mode, 0 | 3) && !matches!(detail, 4..=6) {
                    (self.held_key, self.typing) = Default::default();
                    self.is_focused = ev.code == proto::EV_FOCUS_IN;
                    self.tell_method()?;
                    if let Some(told) = &self.told {
                        told.is_active(ev.code == proto::EV_FOCUS_IN);
                    }
                    self.out.push_back(DisplayEvent::Ui(Event::WindowFocus(
                        ev.code == proto::EV_FOCUS_IN,
                    )));
                }
            }
            proto::EV_EXPOSE => {
                let rect = Rect::new(
                    i32::from(r.u16_at(8).unwrap_or(0)),
                    i32::from(r.u16_at(10).unwrap_or(0)),
                    i32::from(r.u16_at(12).unwrap_or(0)),
                    i32::from(r.u16_at(14).unwrap_or(0)),
                );
                self.out.push_back(DisplayEvent::Redraw(rect));
            }
            proto::EV_CONFIGURE => {
                self.say_where()?;
                let size = Size::new(
                    i32::from(r.u16_at(20).unwrap_or(0)),
                    i32::from(r.u16_at(22).unwrap_or(0)),
                );
                if size != self.size && size.w > 0 && size.h > 0 {
                    self.size = size;
                    self.reshape()?;
                    let logical = PlatformWindow::size(self);
                    self.out.push_back(DisplayEvent::Ui(Event::Resize(logical)));
                    self.out
                        .push_back(DisplayEvent::Redraw(Rect::new(0, 0, size.w, size.h)));
                }
            }
            proto::EV_CLIENT_MESSAGE => {
                let (ty, w) = proto::client_message_words(raw);
                if ty == self.atoms.wm_protocols && w.first() == Some(&self.atoms.delete) {
                    self.out.push_back(DisplayEvent::Close);
                }
                if ty == self.atoms.used {
                    self.out.push_back(DisplayEvent::Woken);
                    self.hear_method();
                }
                if ty == self.atoms.used
                    && let Some(told) = self.told.clone()
                {
                    if told.is_newly_asked() {
                        self.out.push_back(DisplayEvent::Ui(Event::Listened));
                        self.say_where()?;
                    }
                    for (id, how) in told.take_used() {
                        self.out.push_back(DisplayEvent::Ui(Event::Used(id, how)));
                    }
                }
                self.dragged(ty, w)?;
            }
            proto::EV_MAPPING_NOTIFY => {
                // Of the keys, or of those that hold others.
                if matches!(r.u8_at(4), Some(0 | 1)) {
                    self.keymap = fetch_keymap(&mut self.conn)?;
                }
            }
            proto::EV_PROPERTY_NOTIFY => {
                if r.u32_at(8) == Some(self.atoms.net_wm_state) {
                    self.look_at_state()?;
                }
            }
            proto::EV_SELECTION_CLEAR => {
                if r.u32_at(12) == Some(self.atoms.clipboard) {
                    self.clip = None;
                }
            }
            proto::EV_SELECTION_REQUEST => self.serve_selection(raw)?,
            proto::EV_SELECTION_NOTIFY => self.selection_arrived(raw)?,
            _ => {}
        }
        Ok(())
    }

    /// What the window manager says of the window: whether it is maximised.
    fn look_at_state(&mut self) -> Result<(), DisplayError> {
        let ask = proto::get_property(self.wid, self.atoms.net_wm_state, false, 64);
        let all = self.conn.round_trip(ask)?;
        let count = all.u32_at(16).unwrap_or(0).min(64) as usize;
        let has = |atom: u32| (0..count).any(|i| all.u32_at(32 + 4 * i) == Some(atom));
        let now = has(self.atoms.max_vert) && has(self.atoms.max_horz);
        if now != self.maximised {
            self.maximised = now;
            self.reshape()?;
            let logical = PlatformWindow::size(self);
            self.out.push_back(DisplayEvent::Ui(Event::Resize(logical)));
            self.request_redraw();
        }
        Ok(())
    }

    /// Hand the press that has just been to the window manager, which goes on with it (EWMH,
    /// `_NET_WM_MOVERESIZE`).
    fn hand_over(&mut self, how: u32) {
        let ((x, y), button) = self.pressed;
        let at = |v: i16| i32::from(v).cast_unsigned();
        let data = [at(x), at(y), how, u32::from(button), 1];
        let r = self
            .conn
            .send(proto::ungrab_pointer())
            .and_then(|_| self.root_client_message(self.atoms.move_resize, data));
        self.note(r);
    }

    /// Recompute the outline for the current size and re-apply it.
    fn reshape(&mut self) -> Result<(), DisplayError> {
        let shape = self.shape.filter(|_| !self.full_screen && !self.maximised);
        let (w, h) = (
            u32::try_from(self.size.w).unwrap_or(0),
            u32::try_from(self.size.h).unwrap_or(0),
        );
        self.mask = match shape {
            Some(sh) => scaled(sh, self.scale).mask(w, h),
            None => Mask::full(w, h),
        };
        apply_shape(
            &mut self.conn,
            self.wid,
            self.mode,
            self.shape_major,
            self.kind,
            &self.mask,
        )
    }

    /// How the outline is realised (tests, diagnostics). Callers that care about
    /// anti-aliasing check [`ShapeMode::is_antialiased`].
    pub fn shape_mode(&self) -> ShapeMode {
        self.mode
    }

    /// Is window pixel `(x, y)` inside the outline? Transparent corners are not.
    pub fn hit(&self, x: i32, y: i32) -> bool {
        self.mask.hit(x, y)
    }

    /// Where that is in logical pixels.
    fn logical(&self, x: i16, y: i16) -> (i32, i32) {
        let back = |v: i16| self.scale.back(i32::from(v));
        (back(x), back(y))
    }

    fn pointer(&mut self, x: i16, y: i16, kind: PointerKind, state: u16) {
        // Transparent corners are outside the window. The server already
        // withholds them when the input region is set; this covers the rest
        // (no SHAPE extension). A press there is dropped, a move there becomes
        // one Leave, a release always passes (a drag may end anywhere).
        if self.shape.is_some() && kind != PointerKind::Leave {
            let in_rect =
                x >= 0 && y >= 0 && i32::from(x) < self.size.w && i32::from(y) < self.size.h;
            let hit = self.mask.hit(i32::from(x), i32::from(y));
            if in_rect && !hit {
                match kind {
                    PointerKind::Move if self.pointer_inside => {
                        self.pointer_inside = false;
                        let (x, y) = self.logical(x, y);
                        let mut e = PointerEvent::new(x, y, PointerKind::Leave);
                        e.mods = keys::modifiers(state);
                        self.out.push_back(DisplayEvent::Ui(Event::Pointer(e)));
                        return;
                    }
                    PointerKind::Move | PointerKind::Down(_) => return,
                    _ => {}
                }
            } else if hit {
                self.pointer_inside = true;
            }
        }
        let (x, y) = self.logical(x, y);
        let mut e = PointerEvent::new(x, y, kind);
        e.mods = keys::modifiers(state);
        self.out.push_back(DisplayEvent::Ui(Event::Pointer(e)));
    }

    // -- clipboard ---------------------------------------------------------------------

    fn serve_selection(&mut self, raw: &[u8; 32]) -> Result<(), DisplayError> {
        let r = Reader::new(raw);
        let time = r.u32_at(4).unwrap_or(0);
        let requestor = r.u32_at(12).unwrap_or(0);
        let selection = r.u32_at(16).unwrap_or(0);
        let target = r.u32_at(20).unwrap_or(0);
        let mut prop = r.u32_at(24).unwrap_or(0);
        if prop == 0 {
            prop = target; // obsolete clients
        }
        let a = self.atoms;
        let mut answer = 0;
        if selection == a.clipboard
            && let Some(text) = self.clip.clone()
        {
            if target == a.targets {
                let list = proto::words_le(&[a.targets, a.utf8, proto::ATOM_STRING, a.text]);
                self.conn.send(proto::change_property(
                    requestor,
                    prop,
                    proto::ATOM_ATOM,
                    32,
                    4,
                    &list,
                ))?;
                answer = prop;
            } else if target == a.utf8 || target == a.text || target == proto::ATOM_STRING {
                let bytes: Vec<u8> = if target == a.utf8 {
                    text.into_bytes()
                } else {
                    text.chars()
                        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
                        .collect()
                };
                // The header and padding come out of the request budget.
                if bytes.len() + 64 <= self.conn.max_request_bytes() {
                    let ty = if target == a.utf8 {
                        a.utf8
                    } else {
                        proto::ATOM_STRING
                    };
                    self.conn.send(proto::change_property(
                        requestor,
                        prop,
                        ty,
                        8,
                        bytes.len() as u32,
                        &bytes,
                    ))?;
                    answer = prop;
                }
            }
        }
        let ev = proto::selection_notify_event(time, requestor, selection, target, answer);
        self.conn.send(proto::send_event(requestor, 0, &ev))?;
        Ok(())
    }

    /// A message about something that is dragged over the window.
    fn dragged(&mut self, ty: u32, words: [u32; 5]) -> Result<(), DisplayError> {
        let names = self.atoms.dnd;
        let mut corner = (0, 0);
        if names.is_position(ty) {
            corner = self.corner()?;
        }
        let scale = self.scale;
        let local = |x: i32, y: i32| {
            let back = |v: i32, from: i16| scale.back(v - i32::from(from));
            Point {
                x: back(x, corner.0),
                y: back(y, corner.1),
            }
        };
        let (say, what) = self.held.hear(&names, ty, words, local);
        for one in say {
            self.say_of_dragged(one)?;
        }
        let what = what.map(|w| DisplayEvent::Ui(Event::Files(w)));
        self.out.extend(what);
        Ok(())
    }

    fn say_of_dragged(&mut self, say: drop::Say) -> Result<(), DisplayError> {
        let a = self.atoms.dnd;
        let action = |takes: bool| if takes { a.copy } else { 0 };
        let (to, ty, words) = match say {
            drop::Say::Ask => {
                self.conn.send(proto::convert_selection(
                    self.wid,
                    a.selection,
                    a.list,
                    a.prop,
                ))?;
                return Ok(());
            }
            // And have every step said, also within the same place.
            drop::Say::Status { to, takes } => {
                let flags = u32::from(takes) | 2;
                (to, a.status, [self.wid, flags, 0, 0, action(takes)])
            }
            drop::Say::Finished { to, takes } => {
                let words = [self.wid, u32::from(takes), action(takes), 0, 0];
                (to, a.finished, words)
            }
        };
        let event = proto::client_message_event(to, ty, words);
        self.conn.send(proto::send_event(to, 0, &event))?;
        Ok(())
    }

    fn files_arrived(&mut self, prop: u32) -> Result<(), DisplayError> {
        let mut list = Vec::new();
        if prop != 0 {
            let ask = proto::get_property(self.wid, prop, true, MAX_CLIPBOARD / 4);
            let rep = self.conn.round_trip(ask)?;
            let len = rep.u32_at(16).unwrap_or(0) as usize;
            // One that comes in pieces, or is too long, is none.
            if rep.u32_at(12) == Some(0) && rep.detail == 8 {
                let whole = rep.data_from(32).get(..len);
                list = whole.unwrap_or_default().to_vec();
            }
        }
        let what = self.held.listed(&list);
        let what = what.map(|w| DisplayEvent::Ui(Event::Files(w)));
        self.out.extend(what);
        Ok(())
    }

    fn selection_arrived(&mut self, raw: &[u8; 32]) -> Result<(), DisplayError> {
        let r = Reader::new(raw);
        let target = r.u32_at(16).unwrap_or(0);
        let prop = r.u32_at(20).unwrap_or(0);
        let a = self.atoms;
        if r.u32_at(12) == Some(a.dnd.selection) {
            return self.files_arrived(prop);
        }
        if prop == 0 {
            // Refused. Try the old Latin-1 target once before giving up.
            if target == a.utf8 && !self.tried_string {
                self.tried_string = true;
                self.conn.send(proto::convert_selection(
                    self.wid,
                    a.clipboard,
                    proto::ATOM_STRING,
                    a.prop,
                ))?;
            }
            return Ok(());
        }
        let rep =
            self.conn
                .round_trip(proto::get_property(self.wid, prop, true, MAX_CLIPBOARD / 4))?;
        let ty = rep.u32_at(8).unwrap_or(0);
        let after = rep.u32_at(12).unwrap_or(0);
        let len = rep.u32_at(16).unwrap_or(0) as usize;
        if ty == a.incr || after != 0 || rep.detail != 8 {
            return Ok(()); // INCR, oversize, or not bytes: dropped, not truncated
        }
        let data = rep.data_from(32).get(..len).unwrap_or(&[]);
        let text = if ty == a.utf8 {
            match std::str::from_utf8(data) {
                Ok(s) => s.to_string(),
                Err(_) => return Ok(()),
            }
        } else if ty == proto::ATOM_STRING {
            data.iter().map(|b| char::from(*b)).collect()
        } else {
            return Ok(());
        };
        self.out.push_back(DisplayEvent::Ui(Event::Clipboard(text)));
        Ok(())
    }

    // -- presentation --------------------------------------------------------------------

    fn put_frame(&mut self, frame: &Canvas, damage: Rect) -> Result<(), DisplayError> {
        let fw = i32::try_from(frame.width).unwrap_or(0);
        let fh = i32::try_from(frame.height).unwrap_or(0);
        let x0 = damage.x.max(0);
        let y0 = damage.y.max(0);
        let x1 = damage.right().min(fw);
        let y1 = damage.bottom().min(fh);
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        let (w, rows) = (
            usize::try_from(x1 - x0).unwrap_or(0),
            usize::try_from(y1 - y0).unwrap_or(0),
        );
        let (Ok(wx), Ok(sx), Ok(_)) = (u16::try_from(w), i16::try_from(x0), i16::try_from(y0))
        else {
            return Err(DisplayError::Protocol("damage out of range".into()));
        };
        let stride = frame.width as usize * 4;
        let row_bytes = w * 4;
        // A request carries 24 bytes of header besides the pixels.
        let budget = self.conn.max_request_bytes().saturating_sub(32);
        let per = (budget / row_bytes.max(1)).clamp(1, rows);
        let mut y = y0 as usize;
        let mut left = rows;
        while left > 0 {
            let n = per.min(left);
            let mut buf = Vec::with_capacity(n * row_bytes);
            for row in 0..n {
                let start = (y + row) * stride + x0 as usize * 4;
                let src = frame.pixels.get(start..start + row_bytes).unwrap_or(&[]);
                if self.mode == ShapeMode::Argb {
                    // RGBA -> premultiplied B,G,R,A under the outline.
                    self.mask.premultiply_row(
                        (y + row) as i32,
                        x0,
                        src.as_chunks::<4>().0,
                        &mut buf,
                    );
                } else {
                    // RGBA -> B,G,R,X
                    crate::shape::turn_round(src.as_chunks::<4>().0, 0, &mut buf);
                }
            }
            if buf.len() != n * row_bytes {
                return Err(DisplayError::Protocol(
                    "frame buffer is shorter than its size".into(),
                ));
            }
            let (Ok(hn), Ok(dy)) = (u16::try_from(n), i16::try_from(y)) else {
                return Err(DisplayError::Protocol("damage out of range".into()));
            };
            self.conn.send(proto::put_image(
                self.wid,
                self.gc,
                (wx, hn),
                (sx, dy),
                self.depth,
                &buf,
            ))?;
            y += n;
            left -= n;
        }
        Ok(())
    }

    fn root_client_message(&mut self, ty: u32, data: [u32; 5]) -> Result<(), DisplayError> {
        let ev = proto::client_message_event(self.wid, ty, data);
        let root = self.conn.setup.root;
        self.conn
            .send(proto::send_event(root, proto::MASK_ROOT_WM, &ev))?;
        Ok(())
    }
}

fn intern_all(conn: &mut Conn) -> Result<Atoms, DisplayError> {
    // Pipelined: all requests out, then all replies in order.
    let mut seqs = Vec::new();
    for n in ATOM_NAMES.into_iter().chain(drop::ATOM_NAMES) {
        seqs.push(conn.send(proto::intern_atom(n))?);
    }
    let mut ids = Vec::new();
    for s in seqs {
        let r = conn.reply(s)?;
        ids.push(r.u32_at(8).unwrap_or(0));
    }
    let g = |i: usize| ids.get(i).copied().unwrap_or(0);
    let a = Atoms {
        wm_protocols: g(0),
        delete: g(1),
        net_wm_name: g(2),
        utf8: g(3),
        clipboard: g(4),
        targets: g(5),
        motif: g(6),
        change_state: g(7),
        net_wm_state: g(8),
        max_vert: g(9),
        max_horz: g(10),
        prop: g(11),
        incr: g(12),
        text: g(13),
        cm_s0: g(14),
        wtype: g(15),
        wt_dialog: g(16),
        wt_popup_menu: g(17),
        wt_dropdown: g(18),
        wt_tooltip: g(19),
        wt_normal: g(20),
        full_screen: g(21),
        move_resize: g(22),
        icon: g(23),
        used: g(24),
        active: g(25),
        dnd: drop::Names::of(ids.get(ATOM_NAMES.len()..).unwrap_or_default()),
    };
    if ids.len() != ATOM_NAMES.len() + drop::ATOM_NAMES.len()
        || [a.wm_protocols, a.delete, a.utf8, a.clipboard].contains(&0)
    {
        return Err(DisplayError::Protocol(
            "server would not intern atoms".into(),
        ));
    }
    Ok(a)
}

/// Major opcode of an extension, if the server has it.
fn query_major(conn: &mut Conn, name: &str) -> Option<u8> {
    let q = conn.round_trip(proto::query_extension(name)).ok()?;
    let present = q.body.first().copied().unwrap_or(0) != 0;
    let major = q.body.get(1).copied().unwrap_or(0);
    (present && major != 0).then_some(major)
}

/// Is a compositing manager running on screen 0? EWMH: it owns the selection
/// `_NET_WM_CM_S0`. Fail closed: any error counts as "none", which picks the
/// SHAPE fallback (always correct, merely aliased).
fn compositor_running(conn: &mut Conn, atom: u32) -> bool {
    if atom == 0 {
        return false;
    }
    conn.round_trip(proto::get_selection_owner(atom))
        .ok()
        .and_then(|r| r.u32_at(8))
        .is_some_and(|owner| owner != 0)
}

/// Clip the window (and its input) to the outline, as the mode allows.
fn apply_shape(
    conn: &mut Conn,
    wid: u32,
    mode: ShapeMode,
    major: Option<u8>,
    kind: WindowKind,
    mask: &Mask,
) -> Result<(), DisplayError> {
    let Some(major) = major else {
        return Ok(());
    };
    if matches!(mode, ShapeMode::Rect | ShapeMode::Software) {
        return Ok(());
    }
    // A tooltip never takes the pointer: an empty input region.
    let rects: Vec<(i16, i16, u16, u16)> = if kind == WindowKind::Tooltip {
        Vec::new()
    } else {
        mask.rects()
            .iter()
            .filter_map(|r| {
                Some((
                    i16::try_from(r.x).ok()?,
                    i16::try_from(r.y).ok()?,
                    u16::try_from(r.w).ok()?,
                    u16::try_from(r.h).ok()?,
                ))
            })
            .collect()
    };
    if mode == ShapeMode::ShapeExt {
        // Bounding region: the visible, clipped shape. Aliased.
        let all: Vec<_> = mask
            .rects()
            .iter()
            .filter_map(|r| {
                Some((
                    i16::try_from(r.x).ok()?,
                    i16::try_from(r.y).ok()?,
                    u16::try_from(r.w).ok()?,
                    u16::try_from(r.h).ok()?,
                ))
            })
            .collect();
        conn.send(proto::shape_rectangles(major, wid, 0, &all))?;
    }
    // Input region: transparent corners belong to the window below.
    conn.send(proto::shape_rectangles(major, wid, 2, &rects))?;
    Ok(())
}

fn fetch_keymap(conn: &mut Conn) -> Result<KeyMap, DisplayError> {
    let min = conn.setup.min_keycode;
    let max = conn.setup.max_keycode;
    if max < min {
        return Err(DisplayError::Protocol("bad keycode range".into()));
    }
    let count = max - min + 1;
    let r = conn.round_trip(proto::get_keyboard_mapping(min, count))?;
    let per = usize::from(r.detail);
    let syms: Vec<u32> = r
        .data_from(32)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    let held = conn.round_trip(proto::get_modifier_mapping())?;
    let keys = held.data_from(32);
    let keys = keys.get(..usize::from(held.detail) * 8).unwrap_or(&[]);
    Ok(KeyMap::new(min, per, syms).held_by(keys))
}

fn enable_big_requests(conn: &mut Conn) {
    // Optional: any failure leaves the normal limit in force.
    let Ok(q) = conn.round_trip(proto::query_extension("BIG-REQUESTS")) else {
        return;
    };
    let present = q.body.first().copied().unwrap_or(0) != 0;
    let major = q.body.get(1).copied().unwrap_or(0);
    if !present || major == 0 {
        return;
    }
    if let Ok(r) = conn.round_trip(proto::Req::new(major, 0))
        && let Some(words) = r.u32_at(8)
    {
        conn.enable_big_requests(words);
    }
}

/// The dots per inch that the desktop has text drawn at, which is how it says that all is to
/// be larger (`Xft.dpi` among the resources of the root window).
fn scale_of(conn: &mut Conn, root: u32) -> Scale {
    let ask = proto::get_property(root, proto::ATOM_RESOURCE_MANAGER, false, MAX_RESOURCES);
    let Ok(rep) = conn.round_trip(ask) else {
        return Scale::ONE;
    };
    let len = rep.u32_at(16).unwrap_or(0) as usize;
    let data = rep.data_from(32).get(..len).filter(|_| rep.detail == 8);
    dpi_in(&String::from_utf8_lossy(data.unwrap_or_default())).map_or(Scale::ONE, Scale::from_dpi)
}

fn dpi_in(resources: &str) -> Option<u32> {
    let value = resources.lines().find_map(|l| l.strip_prefix("Xft.dpi:"))?;
    // Some write a fraction.
    value.trim().split('.').next()?.parse().ok()
}

fn scaled(shape: WindowShape, scale: Scale) -> WindowShape {
    shape.scaled(u32::try_from(scale.dpi()).unwrap_or(96))
}

/// The cursors that are used, by their number in the X cursor font.
const GLYPHS: [u16; 13] = [68, 152, 60, 150, 34, 52, 24, 108, 116, 134, 14, 136, 12];

fn glyph_of(shape: CursorShape) -> u16 {
    use px_ui::input::ResizeEdge as E;
    match shape {
        CursorShape::Default => 68,
        CursorShape::Text => 152,
        CursorShape::Pointer => 60,
        CursorShape::Busy => 150,
        CursorShape::Cross => 34,
        CursorShape::Move => 52,
        CursorShape::Forbidden => 24,
        CursorShape::Resize(E::East | E::West) => 108,
        CursorShape::Resize(E::North | E::South) => 116,
        CursorShape::Resize(E::NorthWest) => 134,
        CursorShape::Resize(E::SouthEast) => 14,
        CursorShape::Resize(E::NorthEast) => 136,
        CursorShape::Resize(E::SouthWest) => 12,
    }
}

impl PlatformWindow for X11Window {
    fn config(&self) -> PlatformConfig {
        PlatformConfig::desktop()
    }

    fn size(&self) -> Size {
        Size::new(self.scale.back(self.size.w), self.scale.back(self.size.h))
    }

    fn scale(&self) -> Scale {
        self.scale
    }

    fn frame_size(&self) -> Size {
        self.size
    }

    fn present(&mut self, frame: &Canvas, damage: Rect) -> Result<(), PlatformError> {
        self.put_frame(frame, damage)
            .map_err(|e| PlatformError::Present(e.to_string()))
    }

    fn set_cursor(&mut self, shape: CursorShape) {
        let glyph = glyph_of(shape);
        let at = GLYPHS.iter().position(|g| *g == glyph);
        let c = at.and_then(|i| self.cursors.get(i)).copied().unwrap_or(0);
        let r = self
            .conn
            .send(proto::set_window_cursor(self.wid, c))
            .map(|_| ());
        self.note(r);
    }

    /// No input method on X11 yet (XIM or a D-Bus client is its own ADR).
    fn set_ime_allowed(&mut self, allowed: bool) {
        self.is_typed_in = allowed;
        let r = self.tell_method();
        self.note(r);
    }

    fn set_ime_cursor_area(&mut self, area: Rect) {
        if self.caret != area {
            self.caret = area;
            let r = self.tell_method();
            self.note(r);
        }
    }

    fn clipboard_write(&mut self, text: &str) {
        self.clip = Some(text.to_string());
        let r = self
            .conn
            .send(proto::set_selection_owner(self.wid, self.atoms.clipboard))
            .map(|_| ());
        self.note(r);
    }

    fn clipboard_request_read(&mut self) {
        if let Some(t) = self.clip.clone() {
            // We own the selection: no round trip through the server.
            self.out.push_back(DisplayEvent::Ui(Event::Clipboard(t)));
            return;
        }
        self.tried_string = false;
        let a = self.atoms;
        let r = self
            .conn
            .send(proto::convert_selection(
                self.wid,
                a.clipboard,
                a.utf8,
                a.prop,
            ))
            .map(|_| ());
        self.note(r);
    }

    fn takes_files(&mut self, takes: bool) {
        if let Some(say) = self.held.takes(takes) {
            let r = self.say_of_dragged(say);
            self.note(r);
        }
    }

    fn window_action(&mut self, action: WindowAction) {
        let a = self.atoms;
        let r = match action {
            WindowAction::Close => {
                self.out.push_back(DisplayEvent::Close);
                Ok(())
            }
            // ICCCM: WM_CHANGE_STATE to the root with IconicState (3).
            WindowAction::Minimize => self.root_client_message(a.change_state, [3, 0, 0, 0, 0]),
            // EWMH: toggle both maximised axes.
            WindowAction::Maximize => {
                self.root_client_message(a.net_wm_state, [2, a.max_vert, a.max_horz, 1, 0])
            }
            // EWMH: 2 says that the reader wants it, who has just opened something elsewhere.
            WindowAction::Front => self.root_client_message(a.active, [2, 0, 0, 0, 0]),
            // The same, and which of the two it is to be.
            WindowAction::FullScreen(on) => {
                self.full_screen = on;
                let change = [u32::from(on), a.full_screen, 0, 1, 0];
                self.root_client_message(a.net_wm_state, change)
                    .and_then(|()| self.reshape())
            }
        };
        self.note(r);
    }

    fn set_icon(&mut self, sizes: &[Canvas]) {
        // EWMH: for each its width, its height, and its pixels as ARGB.
        let mut all: Vec<u32> = Vec::new();
        for c in sizes {
            all.extend([c.width, c.height]);
            let pixels = c.pixels.as_chunks::<4>().0.iter();
            all.extend(pixels.map(|&[r, g, b, a]| u32::from_be_bytes([a, r, g, b])));
        }
        let long = u32::try_from(all.len()).unwrap_or(0);
        let r = self.conn.send(proto::change_property(
            self.wid,
            self.atoms.icon,
            proto::ATOM_CARDINAL,
            32,
            long,
            &proto::words_le(&all),
        ));
        self.note(r.map(|_| ()));
    }

    fn tell(&mut self, all: Told) {
        if let Some(told) = &self.told {
            told.tell(all);
        }
    }

    fn is_maximised(&self) -> bool {
        self.maximised
    }

    fn begin_move(&mut self) {
        if self.twice.pressed() {
            self.window_action(WindowAction::Maximize);
        } else {
            self.hand_over(8);
        }
    }

    fn begin_resize(&mut self, edge: ResizeEdge) {
        self.hand_over(match edge {
            ResizeEdge::NorthWest => 0,
            ResizeEdge::North => 1,
            ResizeEdge::NorthEast => 2,
            ResizeEdge::East => 3,
            ResizeEdge::SouthEast => 4,
            ResizeEdge::South => 5,
            ResizeEdge::SouthWest => 6,
            ResizeEdge::West => 7,
        });
    }

    fn request_redraw(&mut self) {
        self.out.push_back(DisplayEvent::Redraw(Rect::new(
            0,
            0,
            self.size.w,
            self.size.h,
        )));
    }
}

impl Display for X11Window {
    fn wait_events(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Vec<DisplayEvent>, DisplayError> {
        loop {
            if let Some(e) = self.failed.take() {
                return Err(e);
            }
            self.conn.drain_buffered()?;
            while let Some(ev) = self.conn.events.pop_front() {
                self.handle(ev)?;
            }
            if let Some(up) = self.released.take() {
                self.key_or_ask(up, false);
            }
            if let Some(e) = self.failed.take() {
                return Err(e);
            }
            if !self.out.is_empty() {
                return Ok(coalesce(self.out.drain(..).collect()));
            }
            let late = self.asked.front().map(|a| a.since.elapsed());
            if late.is_some_and(|late| late >= PATIENCE) {
                // What was typed is typed, with or without it.
                self.is_late = true;
                self.go_on_with_keys(true);
                continue;
            }
            let patience = late.map(|late| PATIENCE - late);
            let wait = match timeout.into_iter().chain(patience).min() {
                None => Wait::Block,
                Some(d) => Wait::For(d),
            };
            if !self.conn.fill(wait)? {
                if timeout.is_none() || patience.is_some_and(|p| timeout > Some(p)) {
                    continue;
                }
                return Ok(Vec::new());
            }
        }
    }
}

impl Drop for X11Window {
    fn drop(&mut self) {
        if let Some(told) = &self.told {
            told.end();
        }
        if let Some(method) = &self.method {
            method.end();
        }
        let _ = self.conn.send(proto::destroy_window(self.wid));
    }
}

/// Keep only the last of consecutive pointer moves and merge redraws.
fn coalesce(v: Vec<DisplayEvent>) -> Vec<DisplayEvent> {
    let mut out: Vec<DisplayEvent> = Vec::with_capacity(v.len());
    for e in v {
        if let (
            Some(DisplayEvent::Ui(Event::Pointer(prev))),
            DisplayEvent::Ui(Event::Pointer(next)),
        ) = (out.last(), &e)
            && prev.kind == PointerKind::Move
            && next.kind == PointerKind::Move
        {
            out.pop();
        }
        out.push(e);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_says_how_large_text_is_to_be() {
        assert_eq!(
            dpi_in("Xcursor.size:\t24\nXft.dpi:\t144\nXft.rgba:\tnone\n"),
            Some(144)
        );
        assert_eq!(dpi_in("Xft.dpi: 120.5"), Some(120));
        for none in [
            "",
            "Xft.dpi:",
            "Xft.dpi: many",
            "Xft.dpi: -96",
            "xft.dpi: 96",
        ] {
            assert_eq!(dpi_in(none), None, "{none}");
        }
    }
}
