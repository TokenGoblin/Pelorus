#![forbid(unsafe_code)]

//! `px-shell [options] [PAGE ...]`
//!
//! Opens a window with the browser chrome and a real page below it. `PAGE` is a
//! path to a local HTML file, `about:welcome`, `about:flex`, `about:long`, or a web
//! address, with or without `https://` (fetched through `px-net`: stylesheets, pictures and
//! web fonts, scripts, cookies and forms); one tab each.
//!
//! ```text
//! --light            light theme
//! --size WxH         initial window size (default 1000x680)
//! --private          read no profile and keep nothing
//! --profile DIR      keep the profile under DIR and not in the user's own place
//! --exit-after-ms N  close after N milliseconds (tools and tests)
//! ```

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use px_broker::links::{self, Links};
use px_display::{WindowOptions, run};
use px_shell::reader::Reader;
use px_shell::remote::{Remote, SystemFaces};
use px_shell::shell::{Opening, Shared, Wake, What};
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::input::Event;
use px_ui::platform::PlatformWindow;
use px_ui::theme::Theme;

struct Args {
    light: bool,
    size: (u32, u32),
    stop: Option<Instant>,
    private: bool,
    profile: Option<PathBuf>,
    pages: Vec<Target>,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        light: false,
        size: (1000, 680),
        stop: None,
        private: false,
        profile: None,
        pages: Vec::new(),
    };
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| -> Result<String, String> {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--light" => a.light = true,
            "--private" => a.private = true,
            "--profile" => a.profile = Some(PathBuf::from(value("--profile")?)),
            "--size" => {
                let v = value("--size")?;
                let (w, h) = v.split_once('x').ok_or("--size wants WxH")?;
                a.size = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            "--exit-after-ms" => {
                let ms: u64 = value("--exit-after-ms")?
                    .parse()
                    .map_err(|_| "bad --exit-after-ms")?;
                a.stop = Some(Instant::now() + Duration::from_millis(ms));
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            page => a.pages.push(Target::from_argument(page)?),
        }
    }
    Ok(a)
}

#[cfg(unix)]
fn open(opts: &WindowOptions) -> Result<(px_display::x11::X11Window, Option<Wake>), String> {
    let (stream, auth) = px_display::x11::discover::open().map_err(|e| e.to_string())?;
    let window = px_display::x11::X11Window::connect(stream, &auth, opts);
    let mut window = window.map_err(|e| e.to_string())?;
    // A desktop without a bus has nobody on it who reads windows, nor an input method.
    let session = px_display::bus::discover::session;
    let waking = px_display::x11::discover::open().ok();
    let wake = waking.and_then(|w| window.waker(w));
    if let (Some(read), Some(keys), Some(wake)) = (session(), session(), &wake) {
        window.join(px_brand::PRODUCT_NAME, [read, keys], Arc::clone(wake));
    }
    Ok((window, wake))
}

#[cfg(windows)]
fn open(opts: &WindowOptions) -> Result<(px_display::win32::Win32Window, Option<Wake>), String> {
    let window = px_display::win32::Win32Window::create(opts).map_err(|e| e.to_string())?;
    let wake = window.waker();
    Ok((window, Some(wake)))
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let result = parse_args(&argv).and_then(real_main);
    if let Err(e) = result {
        eprintln!("px-shell: {e}");
        std::process::exit(1);
    }
}

/// What every window of the browser is opened with.
struct Common {
    shared: Arc<Shared>,
    /// Where other programs pass on what they open (ADR 110).
    place: Option<String>,
    private: bool,
    stop: Option<Instant>,
    /// The windows that were opened from others, each on a thread of its own.
    more: Mutex<Vec<JoinHandle<()>>>,
}

fn real_main(args: Args) -> Result<(), String> {
    let root = args.profile.or_else(px_store::profile::default_root);
    let root = root.filter(|_| !args.private);
    // The browser that has this profile is the one to open more in (ADR 110).
    let place = root.as_deref().map(|r| links::place(px_brand::LINKS, r));
    if let Some(place) = &place {
        #[cfg(windows)]
        px_display::win32::let_others_front();
        let addresses: Vec<String> = args.pages.iter().map(Target::to_address).collect();
        if links::pass_on(place, &addresses) {
            return Ok(());
        }
    }
    // Real pages name families the bundled set does not have; draw them in the
    // bundled Noto Sans rather than the conformance fallback (Ahem squares).
    px_layout::text::set_web_fallback(true);
    // serif, sans-serif, monospace, system-ui, cursive, fantasy: the installed
    // faces if there are any, the bundled Noto Sans otherwise.
    px_shell::fonts::install_system_generics();
    let reader = Arc::new(Reader::new());
    let net = Net::over(Arc::clone(&reader) as Arc<_>);
    // By the time an address is typed it runs. One that cannot be started here is started
    // by the first load, which says what is wrong.
    let _ = std::thread::Builder::new().spawn(move || reader.start());
    let net = match root {
        Some(root) => net.with_profile(root),
        None => net,
    };
    let net = net.with_downloads(px_store::downloads::default_folder());
    let theme = if args.light || net.settings().is_ok_and(|s| s.light) {
        Theme::Light
    } else {
        Theme::Dark
    };
    let common = Arc::new(Common {
        shared: Shared::new(net),
        place,
        private: args.private,
        stop: args.stop,
        more: Mutex::default(),
    });
    let ended = show(&common, args.size, theme, First::Start(args.pages));
    // The browser is there until its last window is closed.
    while let Some(window) = more(&common).pop() {
        let _ = window.join();
    }
    ended
}

fn more(common: &Common) -> MutexGuard<'_, Vec<JoinHandle<()>>> {
    common.more.lock().unwrap_or_else(PoisonError::into_inner)
}

/// As much as the first thread of a program has on Linux.
const STACK: usize = 8 << 20;

/// What a window has first.
enum First {
    /// What the browser was started with, and the tabs of the last time.
    Start(Vec<Target>),
    /// What another window opened it for.
    Beside(What),
}

/// Have a window until it is closed.
fn show(common: &Arc<Common>, size: (u32, u32), theme: Theme, first: First) -> Result<(), String> {
    let opts = WindowOptions::new(px_brand::PRODUCT_NAME, size.0, size.1);
    let (mut window, wake) = open(&opts)?;
    let sizes = [16, 24, 32, 48, 64, 128];
    let icon = sizes.map(|side| px_paint::svg::drawn(px_brand::LOGO, side));
    window.set_icon(&icon.into_iter().flatten().collect::<Vec<_>>());
    let (size, config) = (window.size(), window.config());
    let pages = Box::new(Remote::new(Arc::new(SystemFaces)));
    let start = match &first {
        First::Start(start) => start.as_slice(),
        First::Beside(_) => &[],
    };
    let mut shell = Shell::beside(&common.shared, (size, config), theme, start, pages);
    let all = Arc::clone(common);
    shell.open_windows(move |opening| open_beside(&all, opening));
    shell.open_saved_files(px_broker::outside::hand);
    // Without a place of its own the browser does without: each start is a window then.
    if let (Some(place), Some(wake)) = (common.place.clone(), wake.clone()) {
        shell.hear_links(move || Links::open(&place, Arc::clone(&wake)).ok());
    }
    if let Some(wake) = wake {
        shell.wake_with(wake);
    }
    match first {
        First::Start(start) => {
            shell.bring_tabs_back(!start.is_empty());
            shell.be_ready_for_address();
            shell.lead();
        }
        First::Beside(what) => shell.begin_with(what),
    }
    let shell = RefCell::new(shell);
    let ended = run(
        &mut window,
        common.stop,
        |w, ev: Event| shell.borrow_mut().handle(w, ev),
        |w, last| {
            let mut shell = shell.borrow_mut();
            shell.fit(w);
            shell.frame_over(last)
        },
        |w| shell.borrow_mut().poll(w),
        |w| shell.borrow_mut().closing(w),
    );
    shell.borrow_mut().close();
    ended.map_err(|e| e.to_string())
}

/// Open a window from another. Whether it is on its way.
fn open_beside(common: &Arc<Common>, opening: Opening) -> bool {
    let Opening { what, theme, size } = opening;
    // One that keeps nothing is a browser of its own, with nothing of this one. The other way
    // round it is the same: from such a window the reader opens one of the browser they have.
    let start: Option<&[&str]> = match (&what, theme) {
        (What::Private, Theme::Light) => Some(&["--private", "--light"]),
        (What::Private, Theme::Dark) => Some(&["--private"]),
        (What::Nothing, _) if common.private => Some(&[]),
        _ => None,
    };
    if let Some(start) = start {
        return px_broker::another::start(start).is_ok();
    }
    let side = |n: i32| u32::try_from(n).unwrap_or(1);
    let size = (side(size.w), side(size.h));
    let all = Arc::clone(common);
    let begun = std::thread::Builder::new()
        .name("window".into())
        .stack_size(STACK)
        .spawn(move || {
            if let Err(e) = show(&all, size, theme, First::Beside(what)) {
                eprintln!("px-shell: {e}");
            }
        });
    let Ok(window) = begun else { return false };
    let mut windows = more(common);
    windows.retain(|w| !w.is_finished());
    windows.push(window);
    true
}
