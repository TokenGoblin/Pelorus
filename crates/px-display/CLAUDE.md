# px-display

The window layer: hand-written X11 (safe Rust over a `UnixStream`) and Win32
(`windows-sys`), implementing `px_ui::platform::PlatformWindow`. ADR 044,
accepted by the user 2026-11-05. No `winit`, `wgpu`, `softbuffer`; no native
Wayland (XWayland covers Wayland sessions).

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- Third unsafe-permitted crate, same rule as `px-sandbox`:
  `#![deny(unsafe_op_in_unsafe_fn)]` and a `// SAFETY:` comment on every unsafe
  block. All unsafe lives in `src/win32.rs` and `src/win32/uia.rs`; the `x11`
  module has none and must stay that way. `cargo xtask unsafe-headers` enforces the header, the comments
  and the next rule.
- Only the browser binary (`px-broker`) may depend on this crate. A content,
  GPU or network process never holds a display connection (invariant 1).
- The X11 decoder reads bytes from the server and from other applications. It
  carries the workspace panic lints (no unwrap/expect/panic/indexing); every read
  is bounds-checked and every length is capped (`proto::MAX_MESSAGE`). Fail
  closed: a protocol error closes the window.
- The socket and the Xauthority cookie come from the broker (`x11::discover` and
  `bus::discover` are that code, kept separate so the move is a file move). Nothing else here opens
  files or connects.
- `src/win32.rs` is written on Linux. What tries it is `crates/px-shell/tests/window.rs`,
  which CI runs on Windows by itself (`window.yml`): it starts the browser, looks at the
  screen and uses the mouse and the keyboard. Input methods, a second screen of another
  scale and dragged files are not tried by anything.
- `src/win32/uia.rs` says to Windows what is in the window (ADR 100). It is called on the
  system's threads: it touches `Shared` and nothing else of the window, holds no lock over a
  call, and does nothing itself (`WM_USED`). What can be tried without Windows is in `tree.rs`.
- `src/bus/` says it to Linux (ADR 101), and asks input methods there (ADR 102), by a D-Bus client
  of our own, without `unsafe`. The window
  never waits for a bus: `Shared` and `Method` are all that it touches, and that only puts into a queue. What
  comes from a bus is read as if anybody had sent it (fuzz target `bus_message`).
- Tests: `tests/bus.rs` needs a `dbus-daemon` besides, and skips as loudly. `tests/xvfb.rs` starts a real Xvfb per test and skips (loudly) without
  one. `px-chrome-demo` (`--features demo`) shows the chrome in a window.
- Every window is a squircle (ui-direction.md): `WindowOptions` carries a `WindowShape` by default; `ShapeMode` says how it was realised and nothing falls back to a rectangle silently. See docs/research/phase-18-squircle-windows.md.
