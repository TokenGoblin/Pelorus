//! The Win32 backend: `windows-sys`, one top-level window, `StretchDIBits`
//! presentation, per-monitor-v2 DPI, keyboard, mouse, IMM32 composition and the
//! Unicode text clipboard. This file and `win32/uia.rs` hold every `unsafe` block in the
//! crate; each has a `// SAFETY:` comment, to be reviewed against the Win32
//! documentation (ADR 044, the same rule as `px-sandbox`).
//!
//! Written on Linux. `crates/px-shell/tests/window.rs` uses it on Windows, in CI.
//!
//! Design notes:
//! - The window procedure receives a pointer to [`State`], stored in
//!   `GWLP_USERDATA`. `State` is only ever borrowed shared, and all mutation goes
//!   through `Cell`/`RefCell`, because `ShowWindow`, `SetWindowPos` and
//!   `CreateWindowExW` send messages synchronously: the window procedure runs
//!   inside our own method calls. No `RefCell` borrow is held across a call that
//!   can dispatch a message.
//! - Sizes the chrome sees are logical (96 dpi) pixels, and mouse coordinates are
//!   divided by the scale. A frame is drawn at the size of the physical client area.
//!   One that is not, because the window was resized since, is stretched to it.
//! - While Windows runs its own modal move/size loop the window procedure keeps
//!   being called but `wait_events` is not, so events queue until it ends.
//! - AltGr arrives as Ctrl+Alt; both are cleared for key events so that the
//!   `WM_CHAR` text it produces is not also a shortcut.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_paint::raster::Canvas;
use px_ui::chrome::PlatformConfig;
use px_ui::geom::{Point, Rect, Scale, Size};
use px_ui::input::{
    Brought, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
    Preedit, ResizeEdge, Stroke, WheelEvent, WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BeginPaint,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, GetDC, GetMonitorInfoW, HALFTONE, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode,
    StretchDIBits,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Accessibility::UiaRootObjectId;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR,
    IACE_DEFAULT, ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext,
    ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, MapVirtualKeyW, ReleaseCapture, SetCapture, TME_LEAVE,
    TRACKMOUSEEVENT, ToUnicode, TrackMouseEvent, VIRTUAL_KEY, VK_APPS, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F12, VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU,
    VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RWIN,
    VK_SHIFT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT,
    CreateIcon, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, HICON,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, HTTRANSPARENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM,
    IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT, IsIconic,
    IsZoomed, LoadCursorW, MINMAXINFO, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
    PostMessageW, QS_ALLINPUT, RegisterClassExW, SIZE_MAXIMIZED, SIZE_MINIMIZED, SM_CXICON,
    SM_CXSMICON, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOZORDER, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPlacement, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
    WINDOWPLACEMENT, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_GETOBJECT, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_PAINT, WM_QUIT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SETICON, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP,
    WS_THICKFRAME,
};

use crate::{Display, DisplayError, DisplayEvent, Mask, WindowKind, WindowOptions, WindowShape};

mod uia;

const CF_UNICODETEXT: u32 = 13;
const MAX_CLIPBOARD_UNITS: usize = 1 << 20;
const MAPVK_VK_TO_VSC: u32 = 0;
const MAPVK_VK_TO_CHAR: u32 = 2;
const INFINITE: u32 = u32::MAX;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WAIT_TIMEOUT: u32 = 0x102;
/// The most files that are taken at once.
const MAX_FILES: u32 = 256;
/// The smallest that a window can be made, in logical pixels.
const LEAST: (i32, i32) = (400, 260);
const CLASS_NAME: &str = "px_display_window";

struct State {
    hwnd: Cell<HWND>,
    /// Physical client size.
    client: Cell<(i32, i32)>,
    dpi: Cell<u32>,
    queue: RefCell<VecDeque<DisplayEvent>>,
    /// Last presented frame as top-down BGRA, `frame_size` physical pixels.
    bgra: RefCell<Vec<u8>>,
    /// Where the system reads it from, for a window with corners.
    section: RefCell<Option<Section>>,
    frame_size: Cell<(i32, i32)>,
    high_surrogate: Cell<Option<u16>>,
    tracking_leave: Cell<bool>,
    /// Last pointer position in logical pixels; the wheel message carries screen
    /// coordinates, so the chrome is given the pointer's last client position.
    last_pos: Cell<(i32, i32)>,
    /// What the wheel was turned and has not moved the page by, in 120ths of a pixel.
    turned: Cell<i32>,
    buttons_down: Cell<u32>,
    cursor: Cell<CursorShape>,
    composing: Cell<bool>,
    ime_area: Cell<Rect>,
    kind: WindowKind,
    shape: Option<WindowShape>,
    /// Squircle outline at the current physical client size and DPI; full when
    /// there is no shape.
    mask: RefCell<Mask>,
    /// The press that started a pointer sequence landed inside the outline.
    pointer_inside: Cell<bool>,
    mask_key: Cell<(u32, u32, u32)>,
    /// Where the window was before it covered the screen, for as long as it does.
    before: Cell<Option<WINDOWPLACEMENT>>,
    /// It is as large as the desktop lets it be, and has no corners and no edges there.
    maximised: Cell<bool>,
    twice: Cell<crate::Twice>,
    /// What programs that read the window to somebody are told, once one has asked.
    told: OnceCell<Arc<uia::Shared>>,
}

impl State {
    /// Rebuild the outline mask when the physical size or DPI changed.
    fn refresh_mask(&self) {
        let (w, h) = self.client.get();
        let (w, h) = (u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0));
        let key = (w, h, self.dpi.get());
        if self.mask_key.get() == key {
            return;
        }
        let Ok(mut m) = self.mask.try_borrow_mut() else {
            return;
        };
        *m = match self.shape.filter(|_| !self.fills()) {
            Some(s) => s.scaled(key.2).mask(w, h),
            None => Mask::full(w, h),
        };
        self.mask_key.set(key);
    }

    /// It covers the screen, and has no corners and no edges there.
    fn is_full_screen(&self) -> bool {
        self.before.get().is_some()
    }

    /// It has no corners and no edges.
    fn fills(&self) -> bool {
        self.is_full_screen() || self.maximised.get()
    }

    fn hit(&self, x: i32, y: i32) -> bool {
        self.mask.try_borrow().map(|m| m.hit(x, y)).unwrap_or(true)
    }

    fn push(&self, e: DisplayEvent) {
        if let Ok(mut q) = self.queue.try_borrow_mut() {
            q.push_back(e);
        }
    }

    fn scale(&self) -> Scale {
        Scale::from_dpi(self.dpi.get())
    }

    /// Physical to logical.
    fn logical(&self, v: i32) -> i32 {
        self.scale().back(v)
    }

    /// Turn the wheel by what `wParam` says, in 120ths of a notch. A touchpad and a wheel
    /// without notches say it in small parts, and what is less than a pixel is kept.
    fn wheel(&self, wp: WPARAM, is_across: bool) {
        // The high word is signed. Down it is positive away from the user (scroll up), across
        // it is positive to the right.
        let turn = i32::from((wp >> 16) as u16 as i16);
        let turn = if is_across { turn } else { -turn };
        let (by, rest) = notch(self.turned.get(), turn);
        self.turned.set(rest);
        if by != 0 {
            let (x, y) = self.last_pos.get();
            let (dx, dy) = if is_across { (by, 0) } else { (0, by) };
            let mut w = WheelEvent::new(x, y, dx, dy);
            w.mods = modifiers();
            w.notch = turn % 120 == 0;
            self.push(DisplayEvent::Ui(Event::Wheel(w)));
        }
    }

    fn redraw(&self) {
        let (w, h) = self.client.get();
        self.push(DisplayEvent::Redraw(Rect::new(0, 0, w, h)));
    }

    fn logical_size(&self) -> Size {
        let (w, h) = self.client.get();
        Size::new(self.logical(w), self.logical(h))
    }
}

/// Logical pixels that a page moves by for one notch of a wheel.
const NOTCH_PX: i32 = px_ui::input::NOTCH;

/// What a wheel that was turned this far, in 120ths of a notch and after `rest` that came to
/// nothing, moves a page by, and what is left over.
fn notch(rest: i32, turn: i32) -> (i32, i32) {
    let all = rest + turn * NOTCH_PX;
    (all / 120, all % 120)
}

pub struct Win32Window {
    state: Box<State>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn lo(l: isize) -> i32 {
    i32::from((l & 0xffff) as u16 as i16)
}
fn hi(l: isize) -> i32 {
    i32::from(((l >> 16) & 0xffff) as u16 as i16)
}

fn key_down(vk: i32) -> bool {
    // SAFETY: GetKeyState takes a virtual-key code by value, reads thread
    // keyboard state and has no preconditions on its argument.
    unsafe { GetKeyState(vk) < 0 }
}

fn modifiers() -> Modifiers {
    let (mut ctrl, mut alt) = (
        key_down(i32::from(VK_CONTROL)),
        key_down(i32::from(VK_MENU)),
    );
    if ctrl && alt {
        // AltGr.
        ctrl = false;
        alt = false;
    }
    Modifiers {
        shift: key_down(i32::from(VK_SHIFT)),
        alt,
        ctrl,
        meta: key_down(i32::from(VK_LWIN)) || key_down(i32::from(VK_RWIN)),
    }
}

fn map_key(vk: u32) -> Option<Key> {
    let vk16 = u16::try_from(vk).ok()?;
    Some(match vk16 {
        VK_BACK => Key::Backspace,
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_DELETE => Key::Delete,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_SHIFT => Key::Shift,
        VK_CONTROL => Key::Control,
        VK_MENU => Key::Alt,
        VK_LWIN | VK_RWIN => Key::Meta,
        VK_APPS => Key::Menu,
        f @ VK_F1..=VK_F12 => Key::F((f - VK_F1 + 1) as u8),
        0x30..=0x39 | 0x41..=0x5a => {
            let c = char::from_u32(vk)?;
            Key::Char(c.to_ascii_lowercase())
        }
        _ => {
            // SAFETY: MapVirtualKeyW takes two integers and returns an
            // integer; any virtual-key code is a valid argument.
            let ch = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) };
            // The high bit marks a dead key: not a key the chrome can name.
            if ch == 0 || ch & 0x8000_0000 != 0 {
                return None;
            }
            let c = char::from_u32(ch & 0x7fff_ffff)?;
            if c.is_control() {
                return None;
            }
            Key::Char(c.to_lowercase().next().unwrap_or(c))
        }
    })
}

/// What a press of a key types, where it is on the keyboard, and whether it is only held down.
fn stroke_of(vk: u32, lp: LPARAM) -> Stroke {
    let mut scan = (lp >> 16 & 0xff) as u8;
    if scan == 0 {
        // A program that types for somebody need not say where.
        // SAFETY: it takes two numbers and gives one.
        scan = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) } as u8;
    }
    let is_beside = lp >> 24 & 1 == 1;
    // Those beside the letters have the numbers of others, and a mark. They are told apart here
    // as Linux has them.
    let place = match (is_beside, scan) {
        (false, scan) => scan,
        (true, 0x1c) => 96,
        (true, 0x1d) => 97,
        (true, 0x35) => 98,
        (true, 0x38) => 100,
        (true, 0x47..=0x49) => scan - 0x47 + 102,
        (true, 0x4b) => 105,
        (true, 0x4d) => 106,
        (true, 0x4f..=0x53) => scan - 0x4f + 107,
        (true, 0x5b..=0x5c) => scan - 0x5b + 125,
        (true, _) => 0,
    };
    Stroke {
        types: typed_by(vk, u32::from(scan)),
        place,
        repeats: lp >> 30 & 1 == 1,
    }
}

/// The letter that a key types with what is held with it, as if no shortcut was meant.
fn typed_by(vk: u32, scan: u32) -> Option<char> {
    let mut keys = [0u8; 256];
    // SAFETY: the buffer has the 256 bytes that the call fills.
    if unsafe { GetKeyboardState(keys.as_mut_ptr()) } == 0 {
        return None;
    }
    let is_held = |vk: VIRTUAL_KEY| keys.get(usize::from(vk)).is_some_and(|k| k & 0x80 != 0);
    if is_held(VK_CONTROL) != is_held(VK_MENU) {
        // Both are AltGr, and one is a shortcut.
        for vk in [
            VK_CONTROL,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_MENU,
            VK_LMENU,
            VK_RMENU,
        ] {
            if let Some(k) = keys.get_mut(usize::from(vk)) {
                *k = 0;
            }
        }
    }
    let mut out = [0u16; 8];
    // Leave what the keyboard keeps of accents as it is.
    const ONLY_ASKED: u32 = 1 << 2;
    // SAFETY: the state is 256 bytes long and `out` as long as is said, both for the call only.
    let n = unsafe {
        let room = out.len() as i32;
        ToUnicode(vk, scan, keys.as_ptr(), out.as_mut_ptr(), room, ONLY_ASKED)
    };
    let units = out.get(..usize::try_from(n).ok()?)?;
    let mut all = char::decode_utf16(units.iter().copied());
    let one = all.next()?.ok().filter(|c| !c.is_control());
    one.filter(|_| all.next().is_none())
}

/// UTF-16 from the IME, via `ImmGetCompositionStringW`.
fn ime_string(hwnd: HWND, what: u32) -> Option<String> {
    // SAFETY: `hwnd` is our window; ImmGetContext returns a context handle or
    // null, which is checked, and it is released below on every path.
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.is_null() {
        return None;
    }
    // SAFETY: a null buffer with length 0 asks for the size in bytes.
    let bytes = unsafe { ImmGetCompositionStringW(himc, what, null_mut(), 0) };
    let out = if bytes >= 0 && (bytes as usize) <= 2 * MAX_CLIPBOARD_UNITS {
        let mut buf = vec![0u16; bytes as usize / 2];
        // SAFETY: `buf` is a live allocation of `bytes` bytes (rounded down to
        // whole units), and the call writes at most the length we pass.
        let got = unsafe {
            ImmGetCompositionStringW(himc, what, buf.as_mut_ptr().cast(), (buf.len() * 2) as u32)
        };
        if got >= 0 {
            buf.truncate(got as usize / 2);
            Some(String::from_utf16_lossy(&buf))
        } else {
            None
        }
    } else {
        None
    };
    // SAFETY: `himc` came from ImmGetContext for this `hwnd` just above.
    unsafe { ImmReleaseContext(hwnd, himc) };
    out
}

fn place_ime(hwnd: HWND, area: Rect, dpi: u32) {
    let phys = |v: i32| ((i64::from(v) * i64::from(dpi) + 48) / 96) as i32;
    // SAFETY: as in `ime_string`; the context is checked and released.
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.is_null() {
        return;
    }
    let pt = windows_sys::Win32::Foundation::POINT {
        x: phys(area.x),
        y: phys(area.y),
    };
    let comp = COMPOSITIONFORM {
        dwStyle: CFS_POINT,
        ptCurrentPos: pt,
        rcArea: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    };
    let cand = CANDIDATEFORM {
        dwIndex: 0,
        dwStyle: CFS_CANDIDATEPOS,
        ptCurrentPos: windows_sys::Win32::Foundation::POINT {
            x: pt.x,
            y: phys(area.y + area.h),
        },
        rcArea: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    };
    // SAFETY: `himc` is a live input context; both pointers are to fully
    // initialised stack structs that outlive the calls.
    unsafe {
        ImmSetCompositionWindow(himc, &comp);
        ImmSetCandidateWindow(himc, &cand);
        ImmReleaseContext(hwnd, himc);
    }
}

/// Push the last frame to a layered (squircle) window: the frame is stretched to
/// the physical size, premultiplied under the outline mask, copied to a 32-bit
/// DIB section and handed to `UpdateLayeredWindow` with `AC_SRC_ALPHA`, so the
/// edge is anti-aliased and fully transparent pixels let clicks through.
fn update_layered(st: &State) {
    st.refresh_mask();
    let (cw, ch) = st.client.get();
    let (fw, fh) = st.frame_size.get();
    if cw <= 0 || ch <= 0 || fw <= 0 || fh <= 0 {
        return;
    }
    let pixels = {
        let (Ok(bits), Ok(mask)) = (st.bgra.try_borrow(), st.mask.try_borrow()) else {
            return;
        };
        mask.compose_bgra(&bits, fw as u32, fh as u32)
    };
    if pixels.len() != cw as usize * ch as usize * 4 {
        return;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: cw,
            biHeight: -ch, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    };
    let Ok(mut kept) = st.section.try_borrow_mut() else {
        return;
    };
    // SAFETY: GetDC(null) is the screen DC, released below. A section of the size that is wanted
    // has cw*ch*4 writable bytes at `bits` for as long as it is there, and `pixels` was checked
    // above to be exactly that long, so the copy stays inside both. Nothing else writes there,
    // and GdiFlush ends whatever the system still reads. UpdateLayeredWindow gets a DC that has
    // the section selected and pointers to locals that outlive the call.
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return;
        }
        if kept.as_ref().is_none_or(|s| s.size != (cw, ch)) {
            *kept = None;
            *kept = Section::new(screen, &info, (cw, ch));
        }
        if let Some(section) = kept.as_ref() {
            GdiFlush();
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), section.bits.cast::<u8>(), pixels.len());
            let size = SIZE { cx: cw, cy: ch };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                st.hwnd.get(),
                screen,
                null(),
                &size,
                section.dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
        ReleaseDC(null_mut(), screen);
    }
}

/// Memory that the system reads a layered window's picture from, kept from one to the next:
/// the system takes longer to give such memory than to read it.
struct Section {
    dc: windows_sys::Win32::Graphics::Gdi::HDC,
    dib: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    /// What the DC came with, and gets back.
    old: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    /// The pixels, top-down, four bytes each.
    bits: *mut core::ffi::c_void,
    size: (i32, i32),
}

impl Section {
    /// One for a screen DC. `info` says 32 bits a pixel, top-down, and this size.
    fn new(
        screen: windows_sys::Win32::Graphics::Gdi::HDC,
        info: &BITMAPINFO,
        size: (i32, i32),
    ) -> Option<Section> {
        let mut bits: *mut core::ffi::c_void = null_mut();
        // SAFETY: `screen` is a DC of the caller's, `info` a valid BITMAPINFO without a palette,
        // and `bits` an out-pointer. What was made is let go of if the rest could not be, and
        // otherwise when this is dropped.
        unsafe {
            let dib = CreateDIBSection(screen, info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let dc = CreateCompatibleDC(screen);
            if dib.is_null() || bits.is_null() || dc.is_null() {
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                if !dib.is_null() {
                    DeleteObject(dib);
                }
                return None;
            }
            let old = SelectObject(dc, dib);
            Some(Section {
                dc,
                dib,
                old,
                bits,
                size,
            })
        }
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: all of it was made by `new` and is let go of once, the bitmap after the DC has
        // back what it came with.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteDC(self.dc);
            DeleteObject(self.dib);
        }
    }
}

fn blit(st: &State, hdc: windows_sys::Win32::Graphics::Gdi::HDC) {
    if st.shape.is_some() {
        update_layered(st);
        return;
    }
    let Ok(bits) = st.bgra.try_borrow() else {
        return;
    };
    let (fw, fh) = st.frame_size.get();
    let (cw, ch) = st.client.get();
    if fw <= 0 || fh <= 0 || cw <= 0 || ch <= 0 || bits.len() != fw as usize * fh as usize * 4 {
        return;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: fw,
            biHeight: -fh, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    };
    // SAFETY: `hdc` is a device context from BeginPaint/GetDC valid for this
    // call; `bits` holds exactly fw*fh*4 bytes (checked above) matching the
    // 32-bpp top-down header in `info`, and both outlive the call.
    unsafe {
        SetStretchBltMode(hdc, HALFTONE);
        StretchDIBits(
            hdc,
            0,
            0,
            cw,
            ch,
            0,
            0,
            fw,
            fh,
            bits.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

/// The screen that a window is on, and what of it the task bar leaves.
fn desktop_of(hwnd: HWND) -> Option<(RECT, RECT)> {
    // SAFETY: plain data for which zeroes are a value, and its first field is to be its size.
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    // SAFETY: a monitor is there for any window with this flag, and `info` has its size set.
    let known = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info) != 0
    };
    known.then_some((info.rcMonitor, info.rcWork))
}

/// Put our window in the middle of the desktop, no larger than there is room.
fn put_in_the_middle(hwnd: HWND) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `r` is a valid RECT; `hwnd` is our window.
    let known = unsafe { GetWindowRect(hwnd, &mut r) } != 0;
    let Some((_, work)) = desktop_of(hwnd).filter(|_| known) else {
        return;
    };
    let (room_w, room_h) = (work.right - work.left, work.bottom - work.top);
    let (w, h) = (
        (r.right - r.left).min(room_w),
        (r.bottom - r.top).min(room_h),
    );
    let (x, y) = (work.left + (room_w - w) / 2, work.top + (room_h - h) / 2);
    // SAFETY: moving our own window, which is not shown yet.
    unsafe {
        SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `r` is a valid RECT the call fills in; a stale `hwnd` makes the
    // call fail and leave `r` zeroed, which callers treat as an empty window.
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right - r.left, r.bottom - r.top)
}

/// The window procedure.
///
/// # Safety
/// Called only by the system, with the arguments of a message for a window of
/// our class.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: for WM_NCCREATE `lp` points to a CREATESTRUCTW; its
        // `lpCreateParams` is the `*const State` passed to CreateWindowExW.
        unsafe {
            let cs = lp as *const CREATESTRUCTW;
            if !cs.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
    }
    // SAFETY: GWLP_USERDATA holds either 0 or the pointer stored above, to the
    // boxed `State` that `Win32Window` owns until it destroys the window (the
    // pointer is cleared in WM_NCDESTROY). It is only turned into a shared
    // reference, and `State` mutates through Cell/RefCell.
    let st: Option<&State> =
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State).as_ref() };
    let Some(st) = st else {
        // SAFETY: forwarding the system's own arguments.
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    };
    match msg {
        WM_CLOSE => {
            st.push(DisplayEvent::Close);
            0
        }
        // No other form of it is answered: the system makes those from this one.
        WM_GETOBJECT if lp as i32 == UiaRootObjectId && st.kind == WindowKind::Main => {
            if st.told.get().is_none() {
                st.push(DisplayEvent::Ui(Event::Listened));
            }
            let told = st.told.get_or_init(|| uia::Shared::new(hwnd));
            told.answer(wp, lp)
        }
        uia::WM_USED => {
            st.push(DisplayEvent::Woken);
            let used = st.told.get().map(|t| t.take_used()).unwrap_or_default();
            for (id, how) in used {
                st.push(DisplayEvent::Ui(Event::Used(id, how)));
            }
            0
        }
        WM_DESTROY => {
            if let Some(told) = st.told.get() {
                told.end();
            }
            0
        }
        WM_NCDESTROY => {
            // SAFETY: detaching the pointer so no later message sees it.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_ERASEBKGND => 1,
        // A squircle window has no non-client area: the client is the window
        // (WS_THICKFRAME is kept only so the system offers edge resizing). That is so of
        // both forms of the message, and the window is made with the one without `wParam`.
        WM_NCCALCSIZE if st.shape.is_some() => 0,
        WM_GETMINMAXINFO if st.shape.is_some() && st.kind == WindowKind::Main => {
            // Without a caption the system would have it cover the task bar.
            if let Some((screen, work)) = desktop_of(hwnd) {
                // SAFETY: for WM_GETMINMAXINFO `lp` points to a MINMAXINFO that is ours to
                // change for as long as the message is.
                if let Some(info) = unsafe { (lp as *mut MINMAXINFO).as_mut() } {
                    info.ptMaxPosition.x = work.left - screen.left;
                    info.ptMaxPosition.y = work.top - screen.top;
                    info.ptMaxSize.x = work.right - work.left;
                    info.ptMaxSize.y = work.bottom - work.top;
                    let least = |v: i32| v * st.scale();
                    info.ptMinTrackSize.x = least(LEAST.0).min(info.ptMaxSize.x);
                    info.ptMinTrackSize.y = least(LEAST.1).min(info.ptMaxSize.y);
                }
            }
            0
        }
        // Alt and a letter are for the page and the chrome. The system would look for a menu,
        // find none and beep. Alt and the space bar open the window's own menu.
        WM_SYSCHAR if wp != 0x20 => 0,
        WM_NCHITTEST if st.shape.is_some() => {
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: `r` is a valid RECT; `hwnd` is our window.
            if unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
                // SAFETY: forwarding the system's own arguments.
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            let (x, y) = (lo(lp) - r.left, hi(lp) - r.top);
            // A tooltip never takes the pointer. Transparent corners belong to
            // whatever is below (same-thread windows honour this; for other
            // processes the layered window's alpha-0 pixels already pass through).
            if st.kind == WindowKind::Tooltip || !st.hit(x, y) {
                return HTTRANSPARENT as LRESULT;
            }
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if matches!(st.kind, WindowKind::Main | WindowKind::Dialog) && !st.fills() {
                // Edge and corner grips for resizing, 6 logical px wide. They
                // are invisible: no hard-edged resize affordance is drawn.
                let g = (6 * i64::from(st.dpi.get()) / 96) as i32;
                let (l, rt, t, b) = (x < g, x >= w - g, y < g, y >= h - g);
                let code = match (l, rt, t, b) {
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, ..) => HTLEFT,
                    (_, true, ..) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ => HTCLIENT,
                };
                return code as LRESULT;
            }
            HTCLIENT as LRESULT
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT {
                hdc: null_mut(),
                fErase: 0,
                rcPaint: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                fRestore: 0,
                fIncUpdate: 0,
                rgbReserved: [0; 32],
            };
            // SAFETY: `ps` is a valid PAINTSTRUCT; BeginPaint is paired with
            // EndPaint on the same window.
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if !hdc.is_null() {
                blit(st, hdc);
            }
            // SAFETY: pairs with the BeginPaint above.
            unsafe { EndPaint(hwnd, &ps) };
            if st.bgra.try_borrow().map(|b| b.is_empty()).unwrap_or(false) {
                st.redraw();
            }
            0
        }
        WM_SIZE => {
            if wp as u32 != SIZE_MINIMIZED {
                st.client.set((lo(lp).max(0), hi(lp).max(0)));
                let maximised = wp as u32 == SIZE_MAXIMIZED;
                if st.maximised.replace(maximised) != maximised {
                    st.mask_key.set((0, 0, 0));
                }
                st.refresh_mask();
                // While an edge is dragged nobody draws a new frame: what there is follows it.
                if st.shape.is_some() {
                    update_layered(st);
                }
                let s = st.logical_size();
                st.push(DisplayEvent::Ui(Event::Resize(s)));
                st.redraw();
            }
            0
        }
        WM_DPICHANGED => {
            st.dpi.set(((wp >> 16) & 0xffff) as u32);
            st.refresh_mask();
            st.push(DisplayEvent::Ui(Event::Scale(st.dpi.get())));
            // The window may keep its size, and then nothing else says so.
            let s = st.logical_size();
            st.push(DisplayEvent::Ui(Event::Resize(s)));
            st.redraw();
            // SAFETY: for WM_DPICHANGED `lp` points to the suggested RECT.
            if let Some(r) = unsafe { (lp as *const RECT).as_ref() } {
                // SAFETY: resizing our own window to the suggested rectangle.
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            0
        }
        WM_SETFOCUS => {
            st.push(DisplayEvent::Ui(Event::WindowFocus(true)));
            0
        }
        WM_KILLFOCUS => {
            st.push(DisplayEvent::Ui(Event::WindowFocus(false)));
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if let Some(key) = map_key(wp as u32) {
                let key = KeyEvent::with(key, modifiers()).by(stroke_of(wp as u32, lp));
                st.push(DisplayEvent::Ui(Event::Key(key)));
            }
            // F10 would have the system look for a menu that this window does not have, and
            // keep the keyboard for it.
            if msg == WM_SYSKEYDOWN && wp as u32 != u32::from(VK_F1 + 9) {
                // SAFETY: forwarding the system's own arguments (Alt+F4 etc.).
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            0
        }
        WM_KEYUP | WM_SYSKEYUP => {
            if let Some(key) = map_key(wp as u32) {
                let key = KeyEvent::with(key, modifiers()).by(Stroke {
                    repeats: false,
                    ..stroke_of(wp as u32, lp)
                });
                st.push(DisplayEvent::Ui(Event::KeyUp(key)));
            }
            if msg == WM_SYSKEYUP && wp as u32 != u32::from(VK_F1 + 9) {
                // SAFETY: forwarding the system's own arguments (F10 and Alt).
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            0
        }
        WM_CHAR => {
            let unit = wp as u16;
            let ch = match (st.high_surrogate.take(), unit) {
                (Some(h), l @ 0xdc00..=0xdfff) => {
                    char::decode_utf16([h, l]).next().and_then(Result::ok)
                }
                (_, h @ 0xd800..=0xdbff) => {
                    st.high_surrogate.set(Some(h));
                    None
                }
                (_, u) => char::from_u32(u32::from(u)),
            };
            if let Some(c) = ch
                && !c.is_control()
            {
                st.push(DisplayEvent::Ui(Event::Text(c.to_string())));
            }
            0
        }
        WM_IME_STARTCOMPOSITION => {
            st.composing.set(true);
            place_ime(hwnd, st.ime_area.get(), st.dpi.get());
            0 // the chrome draws the preedit; no system composition window
        }
        WM_IME_COMPOSITION => {
            let flags = lp as u32;
            if flags & GCS_RESULTSTR != 0
                && let Some(s) = ime_string(hwnd, GCS_RESULTSTR)
                && !s.is_empty()
            {
                st.push(DisplayEvent::Ui(Event::Preedit(None)));
                st.push(DisplayEvent::Ui(Event::Text(s)));
            }
            if flags & GCS_COMPSTR != 0 {
                let text = ime_string(hwnd, GCS_COMPSTR).unwrap_or_default();
                st.push(DisplayEvent::Ui(Event::Preedit(
                    (!text.is_empty()).then_some(Preedit { text }),
                )));
            }
            0
        }
        WM_IME_ENDCOMPOSITION => {
            st.composing.set(false);
            st.push(DisplayEvent::Ui(Event::Preedit(None)));
            0
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
        | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            let kind = match msg {
                WM_LBUTTONDOWN => PointerKind::Down(Button::Primary),
                WM_LBUTTONUP => PointerKind::Up(Button::Primary),
                WM_RBUTTONDOWN => PointerKind::Down(Button::Secondary),
                WM_RBUTTONUP => PointerKind::Up(Button::Secondary),
                WM_MBUTTONDOWN => PointerKind::Down(Button::Middle),
                WM_MBUTTONUP => PointerKind::Up(Button::Middle),
                _ => PointerKind::Move,
            };
            // Transparent corners are outside the window: a press there is
            // dropped, a move there becomes one Leave, a release always passes.
            if st.shape.is_some() {
                let (cx, cy) = (lo(lp), hi(lp));
                let (cw, ch) = st.client.get();
                let in_rect = cx >= 0 && cy >= 0 && cx < cw && cy < ch;
                if in_rect && !st.hit(cx, cy) {
                    match kind {
                        PointerKind::Move if st.pointer_inside.get() => {
                            st.pointer_inside.set(false);
                            st.push(DisplayEvent::Ui(Event::Pointer(PointerEvent::new(
                                st.logical(cx),
                                st.logical(cy),
                                PointerKind::Leave,
                            ))));
                            return 0;
                        }
                        PointerKind::Move | PointerKind::Down(_) => return 0,
                        _ => {}
                    }
                } else if in_rect {
                    st.pointer_inside.set(true);
                }
            }
            match kind {
                PointerKind::Down(_) => {
                    if st.buttons_down.get() == 0 {
                        // SAFETY: capturing the mouse for our own window.
                        unsafe { SetCapture(hwnd) };
                    }
                    st.buttons_down.set(st.buttons_down.get() + 1);
                }
                PointerKind::Up(_) => {
                    st.buttons_down.set(st.buttons_down.get().saturating_sub(1));
                    if st.buttons_down.get() == 0 {
                        // SAFETY: releases the capture taken above.
                        unsafe { ReleaseCapture() };
                    }
                }
                _ => {
                    if !st.tracking_leave.get() {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        // SAFETY: `t` is fully initialised with its size set.
                        if unsafe { TrackMouseEvent(&mut t) } != 0 {
                            st.tracking_leave.set(true);
                        }
                    }
                }
            }
            let mut e = PointerEvent::new(st.logical(lo(lp)), st.logical(hi(lp)), kind);
            e.mods = modifiers();
            st.last_pos.set((e.pos.x, e.pos.y));
            st.push(DisplayEvent::Ui(Event::Pointer(e)));
            0
        }
        WM_MOUSEWHEEL => {
            st.wheel(wp, false);
            0
        }
        WM_MOUSEHWHEEL => {
            st.wheel(wp, true);
            0
        }
        WM_DROPFILES => {
            // What is said while files are held over the window takes an object that the
            // system calls (`IDropTarget`), and is not asked for: this comes when they are
            // let go of.
            let (at, files) = dropped(wp as HDROP);
            let at = Point {
                x: st.logical(at.x),
                y: st.logical(at.y),
            };
            st.push(DisplayEvent::Ui(Event::Files(Brought::LetGo(at, files))));
            0
        }
        WM_MOUSELEAVE => {
            st.tracking_leave.set(false);
            st.push(DisplayEvent::Ui(Event::Pointer(PointerEvent::new(
                -1,
                -1,
                PointerKind::Leave,
            ))));
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xffff) as u32 == HTCLIENT {
                let id = stock_cursor(st.cursor.get());
                // SAFETY: loading a stock system cursor (no module) and
                // selecting it; both accept the values given.
                unsafe { SetCursor(LoadCursorW(null_mut(), id)) };
                return 1;
            }
            // SAFETY: forwarding the system's own arguments.
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        // SAFETY: forwarding the system's own arguments.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

impl Win32Window {
    /// What makes this window look up from any thread.
    #[must_use]
    pub fn waker(&self) -> std::sync::Arc<dyn Fn() + Send + Sync> {
        let hwnd = self.hwnd() as usize;
        // SAFETY: a message of our own with nothing in it; for a window that is gone the call
        // fails.
        std::sync::Arc::new(move || unsafe {
            PostMessageW(hwnd as HWND, uia::WM_USED, 0, 0);
        })
    }

    pub fn create(opts: &WindowOptions) -> Result<Win32Window, DisplayError> {
        // SAFETY: process-wide setting; failure (already set, e.g. by a
        // manifest) is fine and ignored.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let state = Box::new(State {
            hwnd: Cell::new(null_mut()),
            client: Cell::new((0, 0)),
            dpi: Cell::new(96),
            queue: RefCell::new(VecDeque::new()),
            bgra: RefCell::new(Vec::new()),
            section: RefCell::new(None),
            frame_size: Cell::new((0, 0)),
            high_surrogate: Cell::new(None),
            tracking_leave: Cell::new(false),
            turned: Cell::new(0),
            last_pos: Cell::new((0, 0)),
            buttons_down: Cell::new(0),
            cursor: Cell::new(CursorShape::Default),
            composing: Cell::new(false),
            ime_area: Cell::new(Rect::default()),
            kind: opts.kind,
            shape: opts.shape,
            mask: RefCell::new(Mask::full(0, 0)),
            pointer_inside: Cell::new(true),
            mask_key: Cell::new((u32::MAX, 0, 0)),
            before: Cell::new(None),
            maximised: Cell::new(false),
            twice: Cell::new(crate::Twice::default()),
            told: OnceCell::new(),
        });
        let class = wide(CLASS_NAME);
        // SAFETY: a null module name asks for the current executable's handle.
        let hinst = unsafe { GetModuleHandleW(null()) };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            // SAFETY: stock arrow cursor, no module.
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: null_mut(),
        };
        // SAFETY: `wc` is fully initialised and `class` outlives the call. A
        // zero return is "already registered" on a second window, which is fine.
        unsafe { RegisterClassExW(&wc) };

        let shaped = opts.shape.is_some();
        let transient = opts.kind.is_transient();
        // A squircle window is layered with per-pixel alpha (anti-aliased) and
        // has no caption: WS_POPUP, plus a thick frame only so the system offers
        // edge resizing and snapping (WM_NCCALCSIZE removes the frame area).
        // Menus, popups and tooltips are tool windows that never take focus.
        let style = if shaped && transient {
            WS_POPUP
        } else if shaped {
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
        } else if opts.frameless {
            WS_POPUP
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let mut ex_style = 0;
        if shaped {
            ex_style |= WS_EX_LAYERED;
        }
        if transient {
            ex_style |= WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        }
        if opts.kind == WindowKind::Tooltip {
            ex_style |= WS_EX_TRANSPARENT;
        }
        let (x, y) = opts.position.unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let mut r = RECT {
            left: 0,
            top: 0,
            right: i32::try_from(opts.width).unwrap_or(i32::MAX),
            bottom: i32::try_from(opts.height).unwrap_or(i32::MAX),
        };
        // SAFETY: `r` is a valid RECT adjusted in place; 96 dpi until the
        // window exists and WM_DPICHANGED/GetDpiForWindow say otherwise.
        // A shaped window has no non-client area, so its size is its client size.
        if !shaped {
            unsafe { AdjustWindowRectExForDpi(&mut r, style, 0, 0, 96) };
        }
        let title = wide(&opts.title);
        // SAFETY: class and title are NUL-terminated and outlive the call;
        // `lpParam` is the address of the boxed State, which stays put (the
        // Box is moved into `Win32Window` but its heap allocation does not move)
        // and outlives the window (Drop destroys the window first).
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class.as_ptr(),
                title.as_ptr(),
                style,
                x,
                y,
                r.right - r.left,
                r.bottom - r.top,
                null_mut(),
                null_mut(),
                hinst,
                (&*state as *const State).cast(),
            )
        };
        if hwnd.is_null() {
            return Err(DisplayError::Connect("CreateWindowExW failed".into()));
        }
        state.hwnd.set(hwnd);
        // SAFETY: `hwnd` is the window just created.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        state.dpi.set(if dpi == 0 { 96 } else { dpi });
        state.client.set(client_size(hwnd));
        // What was asked for is logical, and the scale is known only now.
        let k = state.scale();
        if k != Scale::ONE {
            let (w, h) = ((r.right - r.left) * k, (r.bottom - r.top) * k);
            // SAFETY: sizing our own window, which is not shown yet.
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    0,
                    0,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
                )
            };
            state.client.set(client_size(hwnd));
        }
        if opts.position.is_none() && opts.kind == WindowKind::Main {
            put_in_the_middle(hwnd);
            state.client.set(client_size(hwnd));
        }
        state.refresh_mask();
        // Start with the input method off; the chrome enables it for the
        // address field (set_ime_allowed).
        // SAFETY: disassociating the default context from our own window.
        unsafe { ImmAssociateContextEx(hwnd, null_mut(), 0) };
        if opts.kind == WindowKind::Main {
            // SAFETY: saying of our own window that files can be dragged there.
            unsafe { DragAcceptFiles(hwnd, 1) };
        }
        // SAFETY: showing our own window.
        unsafe {
            ShowWindow(
                hwnd,
                if transient {
                    SW_SHOWNOACTIVATE
                } else {
                    SW_SHOW
                },
            )
        };
        Ok(Win32Window { state })
    }

    fn hwnd(&self) -> HWND {
        self.state.hwnd.get()
    }
}

/// A picture as an icon of the system. It is the caller's.
fn icon_of(c: &Canvas) -> Option<HICON> {
    let side = i32::try_from(c.width)
        .ok()
        .filter(|_| c.width == c.height)?;
    let mut bgra = Vec::with_capacity(c.pixels.len());
    for &[r, g, b, a] in c.pixels.as_chunks::<4>().0 {
        bgra.extend([b, g, r, a]);
    }
    let count = c.width as usize * c.height as usize;
    if bgra.len() != count * 4 {
        return None;
    }
    // Where the picture has alpha of its own the mask says nothing. Its rows end on 16 bits.
    let mask = vec![0u8; (c.width as usize).div_ceil(16) * 2 * c.height as usize];
    // SAFETY: the colours are side x side pixels of 32 bits in one plane and the mask as many
    // of one bit, in rows of whole words, as was made above. Both are copied by the call.
    let icon = unsafe { CreateIcon(null_mut(), side, side, 1, 32, mask.as_ptr(), bgra.as_ptr()) };
    (!icon.is_null()).then_some(icon)
}

/// Where files were let go of in the client area, and which.
fn dropped(h: HDROP) -> (POINT, Vec<PathBuf>) {
    let mut at = POINT { x: 0, y: 0 };
    let mut files = Vec::new();
    // SAFETY: `h` is the handle that came with WM_DROPFILES, which is ours until DragFinish,
    // called once and last. Each name is asked for by its length first, into a buffer with
    // room for it and the NUL.
    unsafe {
        DragQueryPoint(h, &mut at);
        let count = DragQueryFileW(h, u32::MAX, null_mut(), 0).min(MAX_FILES);
        for i in 0..count {
            let long = DragQueryFileW(h, i, null_mut(), 0);
            let mut name = vec![0u16; long as usize + 1];
            let got = DragQueryFileW(h, i, name.as_mut_ptr(), long + 1);
            if let Some(name) = name.get(..got as usize).filter(|n| !n.is_empty()) {
                files.push(PathBuf::from(OsString::from_wide(name)));
            }
        }
        DragFinish(h);
    }
    (at, files)
}

impl Drop for Win32Window {
    fn drop(&mut self) {
        // SAFETY: destroying the window we created, on its own thread. The
        // window procedure sees State until WM_NCDESTROY clears the pointer,
        // and `state` is dropped only after this returns.
        unsafe { DestroyWindow(self.hwnd()) };
    }
}

/// The system's own cursor of this shape.
fn stock_cursor(shape: CursorShape) -> *const u16 {
    use px_ui::input::ResizeEdge as E;
    match shape {
        CursorShape::Default => IDC_ARROW,
        CursorShape::Text => IDC_IBEAM,
        CursorShape::Pointer => IDC_HAND,
        CursorShape::Busy => IDC_WAIT,
        CursorShape::Cross => IDC_CROSS,
        CursorShape::Move => IDC_SIZEALL,
        CursorShape::Forbidden => IDC_NO,
        CursorShape::Resize(E::East | E::West) => IDC_SIZEWE,
        CursorShape::Resize(E::North | E::South) => IDC_SIZENS,
        CursorShape::Resize(E::NorthWest | E::SouthEast) => IDC_SIZENWSE,
        CursorShape::Resize(E::NorthEast | E::SouthWest) => IDC_SIZENESW,
    }
}

impl PlatformWindow for Win32Window {
    fn config(&self) -> PlatformConfig {
        PlatformConfig::desktop()
    }

    fn size(&self) -> Size {
        self.state.logical_size()
    }

    fn scale(&self) -> Scale {
        self.state.scale()
    }

    fn frame_size(&self) -> Size {
        let (w, h) = self.state.client.get();
        Size::new(w, h)
    }

    fn present(&mut self, frame: &Canvas, damage: Rect) -> Result<(), PlatformError> {
        let (fw, fh) = (
            i32::try_from(frame.width).unwrap_or(0),
            i32::try_from(frame.height).unwrap_or(0),
        );
        let need = fw as usize * fh as usize * 4;
        if frame.pixels.len() != need || need == 0 {
            return Err(PlatformError::Present(
                "frame buffer does not match its size".into(),
            ));
        }
        {
            let mut bgra = self
                .state
                .bgra
                .try_borrow_mut()
                .map_err(|_| PlatformError::Present("frame buffer is in use".into()))?;
            let whole = self.state.frame_size.get() != (fw, fh) || bgra.len() != need;
            if whole {
                bgra.clear();
                bgra.resize(need, 0);
            }
            let d = if whole {
                Rect::new(0, 0, fw, fh)
            } else {
                damage
            };
            let (x0, y0) = (d.x.max(0), d.y.max(0));
            let (x1, y1) = (d.right().min(fw), d.bottom().min(fh));
            for y in y0..y1.max(y0) {
                let a = (y as usize * fw as usize + x0 as usize) * 4;
                let b = (y as usize * fw as usize + x1.max(x0) as usize) * 4;
                let (Some(src), Some(dst)) = (frame.pixels.get(a..b), bgra.get_mut(a..b)) else {
                    continue;
                };
                let pairs = src
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0);
                for (&[r, g, bl, _], d) in pairs {
                    *d = [bl, g, r, 255];
                }
            }
        }
        self.state.frame_size.set((fw, fh));
        // SAFETY: GetDC/ReleaseDC are paired on our own window; the DC is used
        // only inside `blit` before release.
        unsafe {
            let hdc = GetDC(self.hwnd());
            if hdc.is_null() {
                return Err(PlatformError::Present("GetDC failed".into()));
            }
            blit(&self.state, hdc);
            ReleaseDC(self.hwnd(), hdc);
        }
        Ok(())
    }

    fn set_cursor(&mut self, shape: CursorShape) {
        self.state.cursor.set(shape);
        // SAFETY: stock cursor, as in WM_SETCURSOR.
        unsafe {
            SetCursor(LoadCursorW(null_mut(), stock_cursor(shape)));
        }
    }

    fn set_ime_allowed(&mut self, allowed: bool) {
        let flags = if allowed { IACE_DEFAULT } else { 0 };
        // SAFETY: (re)associating or removing the default input context of our
        // own window; a null HIMC with flags 0 disables IME.
        unsafe { ImmAssociateContextEx(self.hwnd(), null_mut(), flags) };
        if allowed {
            place_ime(self.hwnd(), self.state.ime_area.get(), self.state.dpi.get());
        }
    }

    fn set_ime_cursor_area(&mut self, area: Rect) {
        self.state.ime_area.set(area);
        place_ime(self.hwnd(), area, self.state.dpi.get());
    }

    fn clipboard_write(&mut self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * 2;
        // SAFETY: the clipboard is opened for our window and closed on every
        // path. The moveable block is sized for `units`, locked before the copy
        // (the copy stays inside `bytes`) and unlocked before ownership passes
        // to the system with SetClipboardData; only if that fails would the
        // block still be ours, and it is then leaked rather than freed (a
        // failed set means the system may still hold it, so freeing is the
        // riskier mistake).
        unsafe {
            if OpenClipboard(self.hwnd()) == 0 {
                return;
            }
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if !h.is_null() {
                let p = GlobalLock(h).cast::<u16>();
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
                    GlobalUnlock(h);
                    SetClipboardData(CF_UNICODETEXT, h);
                }
            }
            CloseClipboard();
        }
    }

    fn clipboard_request_read(&mut self) {
        let mut out: Option<String> = None;
        // SAFETY: opened for our window and closed on every path. The handle
        // from GetClipboardData is owned by the clipboard and only read while
        // locked; the read is bounded by both GlobalSize and our own cap, and
        // stops at the first NUL.
        unsafe {
            if OpenClipboard(self.hwnd()) != 0 {
                let h = GetClipboardData(CF_UNICODETEXT);
                if !h.is_null() {
                    let size = GlobalSize(h) / 2;
                    let p = GlobalLock(h).cast::<u16>();
                    if !p.is_null() {
                        let n = size.min(MAX_CLIPBOARD_UNITS);
                        let all = std::slice::from_raw_parts(p, n);
                        let end = all.iter().position(|u| *u == 0).unwrap_or(n);
                        out = all.get(..end).map(String::from_utf16_lossy);
                        GlobalUnlock(h);
                    }
                }
                CloseClipboard();
            }
        }
        if let Some(t) = out {
            self.state.push(DisplayEvent::Ui(Event::Clipboard(t)));
        }
    }

    fn window_action(&mut self, action: WindowAction) {
        match action {
            WindowAction::Close => self.state.push(DisplayEvent::Close),
            // SAFETY (all three): ShowWindow on our own window with a valid
            // SW_* command. It may send messages synchronously; no borrow of
            // State is held here.
            WindowAction::Minimize => unsafe {
                ShowWindow(self.hwnd(), SW_MINIMIZE);
            },
            WindowAction::Maximize => unsafe {
                let zoomed = IsZoomed(self.hwnd()) != 0;
                ShowWindow(self.hwnd(), if zoomed { SW_RESTORE } else { SW_MAXIMIZE });
            },
            WindowAction::Front => {
                let hwnd = self.hwnd();
                // SAFETY: calls on our own window with valid arguments, that may send it
                // messages at once; no borrow of State is held here. The system says no to a
                // window that nobody has just meant, and has it blink instead.
                unsafe {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    SetForegroundWindow(hwnd);
                }
            }
            WindowAction::FullScreen(true) => self.cover_the_screen(),
            WindowAction::FullScreen(false) => {
                let Some(before) = self.state.before.take() else {
                    return;
                };
                self.state.mask_key.set((0, 0, 0));
                // SAFETY: `before` is what the system filled in for this window. No borrow
                // of State is held here.
                unsafe { SetWindowPlacement(self.hwnd(), &before) };
                self.state.refresh_mask();
                self.state.redraw();
            }
        }
    }

    fn set_icon(&mut self, sizes: &[Canvas]) {
        // SAFETY: takes two numbers.
        let wanted = [SM_CXSMICON, SM_CXICON]
            .map(|which| unsafe { GetSystemMetricsForDpi(which, self.state.dpi.get()) });
        for (slot, side) in [ICON_SMALL, ICON_BIG].into_iter().zip(wanted) {
            // The nearest that is no smaller, or the largest.
            let side = u32::try_from(side).unwrap_or(32);
            let fits = sizes.iter().filter(|c| c.width >= side);
            let best = fits.min_by_key(|c| c.width);
            let Some(c) = best.or_else(|| sizes.iter().max_by_key(|c| c.width)) else {
                continue;
            };
            if let Some(icon) = icon_of(c) {
                // SAFETY: the message is for our own window, which has the icon from now on.
                // It is not destroyed: the window has it for as long as the program is.
                unsafe { SendMessageW(self.hwnd(), WM_SETICON, slot as WPARAM, icon as LPARAM) };
            }
        }
    }

    fn tell(&mut self, told: px_ui::tell::Told) {
        if let Some(shared) = self.state.told.get() {
            shared.tell(told);
        }
    }

    fn is_maximised(&self) -> bool {
        self.state.maximised.get()
    }

    fn begin_move(&mut self) {
        let mut twice = self.state.twice.get();
        let again = twice.pressed();
        self.state.twice.set(twice);
        if again {
            self.window_action(WindowAction::Maximize);
        } else {
            self.hand_over(HTCAPTION);
        }
    }

    fn begin_resize(&mut self, edge: ResizeEdge) {
        self.hand_over(match edge {
            ResizeEdge::NorthWest => HTTOPLEFT,
            ResizeEdge::North => HTTOP,
            ResizeEdge::NorthEast => HTTOPRIGHT,
            ResizeEdge::East => HTRIGHT,
            ResizeEdge::SouthEast => HTBOTTOMRIGHT,
            ResizeEdge::South => HTBOTTOM,
            ResizeEdge::SouthWest => HTBOTTOMLEFT,
            ResizeEdge::West => HTLEFT,
        });
    }

    fn request_redraw(&mut self) {
        self.state.redraw();
    }
}

impl Win32Window {
    /// Hand the press that has just been to the system, as if it had been on this part of a
    /// frame. It moves or sizes the window until the button is let go of, and returns then.
    fn hand_over(&self, part: u32) {
        let mut at = POINT { x: 0, y: 0 };
        // The system hears of the button from now on.
        self.state.buttons_down.set(0);
        // SAFETY: `at` is a valid POINT, the capture is ours or nobody's, and the message is
        // for our own window, with a point of the screen in `lParam` as it is to have. The
        // window procedure runs until it returns; no borrow of State is held here.
        unsafe {
            ReleaseCapture();
            if GetCursorPos(&mut at) == 0 {
                return;
            }
            let lp = (at.y & 0xffff) << 16 | (at.x & 0xffff);
            SendMessageW(self.hwnd(), WM_NCLBUTTONDOWN, part as WPARAM, lp as LPARAM);
        }
        self.state.redraw();
    }

    /// Be as large as the screen that the window is on, over the task bar too. The system
    /// takes that from the size alone, but not of a window that is maximised.
    fn cover_the_screen(&self) {
        if self.state.is_full_screen() {
            return;
        }
        let hwnd = self.hwnd();
        // SAFETY: both are plain data for which zeroes are a value, and their first field is
        // to be their size.
        let (mut before, mut screen): (WINDOWPLACEMENT, MONITORINFO) =
            unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
        before.length = size_of::<WINDOWPLACEMENT>() as u32;
        screen.cbSize = size_of::<MONITORINFO>() as u32;
        // SAFETY: `hwnd` is our window, and both point to what is to be filled in.
        let known = unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            GetWindowPlacement(hwnd, &mut before) != 0 && GetMonitorInfoW(monitor, &mut screen) != 0
        };
        if !known {
            return;
        }
        self.state.before.set(Some(before));
        self.state.mask_key.set((0, 0, 0));
        let r = screen.rcMonitor;
        // SAFETY: our own window. Both may send messages synchronously; no borrow of State
        // is held here.
        unsafe {
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetWindowPos(
                hwnd,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER,
            );
        }
        self.state.refresh_mask();
        self.state.redraw();
    }
}

impl Display for Win32Window {
    fn wait_events(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Vec<DisplayEvent>, DisplayError> {
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            let mut msg = MSG {
                hwnd: null_mut(),
                message: 0,
                wParam: 0,
                lParam: 0,
                time: 0,
                pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
            };
            // SAFETY: `msg` is a valid MSG; the loop is on the thread that owns
            // the window. DispatchMessageW runs `wndproc`, which only touches
            // State through shared references.
            unsafe {
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        self.state.push(DisplayEvent::Close);
                        continue;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let drained: Vec<DisplayEvent> = self
                .state
                .queue
                .try_borrow_mut()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            if !drained.is_empty() {
                return Ok(coalesce(drained));
            }
            let wait_ms = match deadline {
                None => INFINITE,
                Some(d) => {
                    let left = d.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Ok(Vec::new());
                    }
                    u32::try_from(left.as_millis())
                        .unwrap_or(INFINITE - 1)
                        .max(1)
                }
            };
            // SAFETY: no handles to wait on (count 0, null array), wake on any
            // queued input message of our thread.
            let r = unsafe { MsgWaitForMultipleObjects(0, null(), 0, wait_ms, QS_ALLINPUT) };
            if r == WAIT_TIMEOUT && deadline.is_some() {
                return Ok(Vec::new());
            }
        }
    }
}

/// Let another window of ours come before the others ([`WindowAction::Front`]). The program that
/// the reader has just started may, and may pass that on.
pub fn let_others_front() {
    // SAFETY: takes a number.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Keep only the last of consecutive pointer moves.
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

    /// A touchpad says ten small parts of a notch where a wheel says a whole one.
    #[test]
    fn small_turns_of_the_wheel_add_up() {
        assert_eq!(notch(0, 120), (100, 0));
        assert_eq!(notch(0, -240), (-200, 0));
        let (mut all, mut rest) = (0, 0);
        for _ in 0..40 {
            let (by, left) = notch(rest, -3);
            (all, rest) = (all + by, left);
        }
        assert_eq!((all, rest), (-100, 0));
    }
}

/// What a test uses a window of ours with that another process has: what is on the screen
/// where it is, and the mouse and the keyboard as the reader's hands would move them.
#[cfg(feature = "testing")]
pub mod testing {
    use super::{POINT, RECT, null_mut, wide};
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
        SRCCOPY, SelectObject,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
        MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_WHEEL, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetCursorPos, GetWindowRect, GetWindowThreadProcessId,
        ICON_BIG, IsIconic, IsWindowVisible, IsZoomed, PostMessageW, SW_MINIMIZE, SendMessageW,
        SetCursorPos, SetForegroundWindow, ShowWindow, WM_CLOSE, WM_GETICON,
    };

    /// A window of another process.
    #[derive(Clone, Copy)]
    pub struct Seen(HWND);

    struct Search {
        process: u32,
        found: HWND,
    }

    /// # Safety
    /// Called only by `EnumWindows`, with a window and the `Search` that it was given.
    unsafe extern "system" fn look(hwnd: HWND, to: LPARAM) -> i32 {
        let mut process = 0;
        let mut class = [0u16; 64];
        // SAFETY: both are out-buffers of the sizes that are said, and `hwnd` is a window that
        // the system has just named.
        let (named, visible) = unsafe {
            GetWindowThreadProcessId(hwnd, &mut process);
            (
                GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32),
                IsWindowVisible(hwnd) != 0,
            )
        };
        let ours = wide(super::CLASS_NAME);
        // SAFETY: `to` is the address of the `Search` in `of`, which waits for this.
        let Some(search) = (unsafe { (to as *mut Search).as_mut() }) else {
            return 0;
        };
        let is_ours = class.get(..named.max(0) as usize) == ours.get(..ours.len() - 1);
        if visible && is_ours && process == search.process {
            search.found = hwnd;
            return 0;
        }
        1
    }

    impl Seen {
        /// The window of this process, once it is there.
        #[must_use]
        pub fn of(process: u32) -> Option<Seen> {
            let mut search = Search {
                process,
                found: null_mut(),
            };
            // SAFETY: `look` is called with this `Search` before EnumWindows returns, and not
            // after.
            unsafe { EnumWindows(Some(look), (&raw mut search) as LPARAM) };
            (!search.found.is_null()).then_some(Seen(search.found))
        }

        /// The number that the system has for it.
        #[must_use]
        pub fn handle(self) -> isize {
            self.0 as isize
        }

        /// Where it is on the screen: left, top, width and height.
        #[must_use]
        pub fn place(self) -> (i32, i32, i32, i32) {
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: `r` is a valid RECT. A window that is gone leaves it as it is.
            unsafe { GetWindowRect(self.0, &mut r) };
            (r.left, r.top, r.right - r.left, r.bottom - r.top)
        }

        /// Put it on the task bar.
        pub fn put_away(self) {
            // SAFETY: takes any window by value.
            unsafe { ShowWindow(self.0, SW_MINIMIZE) };
        }

        #[must_use]
        pub fn is_away(self) -> bool {
            // SAFETY: takes any window by value.
            unsafe { IsIconic(self.0) != 0 }
        }

        #[must_use]
        pub fn is_maximised(self) -> bool {
            // SAFETY: takes any window by value.
            unsafe { IsZoomed(self.0) != 0 }
        }

        /// Whether it has an icon of its own for the task bar.
        #[must_use]
        pub fn has_icon(self) -> bool {
            // SAFETY: a message without pointers in it, answered with a handle that is not
            // used.
            unsafe { SendMessageW(self.0, WM_GETICON, ICON_BIG as usize, 0) != 0 }
        }

        /// What the reader sees where it is: width, height, and red, green and blue of each
        /// pixel.
        #[must_use]
        pub fn picture(self) -> Option<(usize, usize, Vec<[u8; 3]>)> {
            let (x, y, w, h) = self.place();
            if w <= 0 || h <= 0 {
                return None;
            }
            let long = usize::try_from(w).ok()? * usize::try_from(h).ok()?;
            // SAFETY: plain data for which zeroes are a value.
            let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = -h; // top-down
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut core::ffi::c_void = null_mut();
            // SAFETY: the section has w x h pixels of four bytes, which `bits` points to until
            // it is deleted; they are copied out before, once GDI has written all of them.
            // Each thing made is checked, and released again.
            unsafe {
                let screen = GetDC(null_mut());
                let dib = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                let mem = CreateCompatibleDC(screen);
                let mut out = None;
                if !dib.is_null() && !bits.is_null() && !mem.is_null() {
                    let old = SelectObject(mem, dib);
                    let done = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
                    GdiFlush();
                    if done != 0 {
                        let all = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), long);
                        let rgb = all.iter().map(|&[b, g, r, _]| [r, g, b]).collect();
                        out = Some((w as usize, h as usize, rgb));
                    }
                    SelectObject(mem, old);
                }
                DeleteDC(mem);
                DeleteObject(dib);
                ReleaseDC(null_mut(), screen);
                out
            }
        }

        /// Have what is typed go to it.
        pub fn come_forward(self) -> bool {
            // SAFETY: takes any window by value.
            unsafe { SetForegroundWindow(self.0) != 0 }
        }

        /// Put the pointer on a point of it.
        pub fn point(self, x: i32, y: i32) {
            let (left, top, ..) = self.place();
            // SAFETY: takes two numbers.
            unsafe { SetCursorPos(left + x, top + y) };
        }

        /// Ask it to close, as the task bar does.
        pub fn close(self) {
            // SAFETY: a message without pointers in it.
            unsafe { PostMessageW(self.0, WM_CLOSE, 0, 0) };
        }
    }

    /// Where the pointer is on the screen.
    #[must_use]
    pub fn pointer() -> (i32, i32) {
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: `at` is a valid POINT.
        unsafe { GetCursorPos(&mut at) };
        (at.x, at.y)
    }

    /// Put the pointer there, as the hand that holds a button does.
    pub fn move_to(x: i32, y: i32) {
        // SAFETY: takes two numbers.
        unsafe { SetCursorPos(x, y) };
    }

    fn send(all: &[INPUT]) -> bool {
        // SAFETY: `all` is as many as is said, of the size that is said, each wholly made.
        let sent = unsafe { SendInput(all.len() as u32, all.as_ptr(), size_of::<INPUT>() as i32) };
        sent as usize == all.len()
    }

    fn mouse(flags: u32, data: u32) -> INPUT {
        // SAFETY: plain data for which zeroes are a value.
        let mut one: INPUT = unsafe { std::mem::zeroed() };
        one.r#type = INPUT_MOUSE;
        one.Anonymous.mi.dwFlags = flags;
        one.Anonymous.mi.mouseData = data;
        one
    }

    fn key(code: u16, unit: u16, flags: u32) -> INPUT {
        // SAFETY: plain data for which zeroes are a value.
        let mut one: INPUT = unsafe { std::mem::zeroed() };
        one.r#type = INPUT_KEYBOARD;
        one.Anonymous.ki.wVk = code;
        one.Anonymous.ki.wScan = unit;
        one.Anonymous.ki.dwFlags = flags;
        one
    }

    /// Press the left button, or let go of it.
    pub fn button(down: bool) -> bool {
        let flags = if down {
            MOUSEEVENTF_LEFTDOWN
        } else {
            MOUSEEVENTF_LEFTUP
        };
        send(&[mouse(flags, 0)])
    }

    /// Turn the wheel towards the reader, by so many notches.
    pub fn wheel(notches: i32) -> bool {
        send(&[mouse(MOUSEEVENTF_WHEEL, (-120 * notches).cast_unsigned())])
    }

    /// Type this.
    pub fn write(text: &str) -> bool {
        let both = |u: u16| {
            [
                key(0, u, KEYEVENTF_UNICODE),
                key(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
            ]
        };
        let all: Vec<INPUT> = text.encode_utf16().flat_map(both).collect();
        send(&all)
    }

    /// Press a key, with others held, by their virtual-key codes.
    pub fn press(held: &[u16], code: u16) -> bool {
        let mut all: Vec<INPUT> = held.iter().map(|k| key(*k, 0, 0)).collect();
        all.extend([key(code, 0, 0), key(code, 0, KEYEVENTF_KEYUP)]);
        all.extend(held.iter().rev().map(|k| key(*k, 0, KEYEVENTF_KEYUP)));
        send(&all)
    }
}
