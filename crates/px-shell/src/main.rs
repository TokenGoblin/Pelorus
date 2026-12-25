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
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_broker::links::{self, Links};
use px_display::{WindowOptions, run};
use px_shell::reader::Reader;
use px_shell::remote::{Remote, SystemFaces};
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::input::Event;
use px_ui::platform::PlatformWindow;
use px_ui::theme::Theme;

type Wake = Arc<dyn Fn() + Send + Sync>;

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

fn real_main(args: Args) -> Result<(), String> {
    let root = args.profile.or_else(px_store::profile::default_root);
    let root = root.filter(|_| !args.private);
    // The window that has this profile is the one to open more in (ADR 110).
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
    let opts = WindowOptions::new(px_brand::PRODUCT_NAME, args.size.0, args.size.1);
    let (mut window, wake) = open(&opts)?;
    let sizes = [16, 24, 32, 48, 64, 128];
    let icon = sizes.map(|side| px_paint::svg::drawn(px_brand::LOGO, side));
    window.set_icon(&icon.into_iter().flatten().collect::<Vec<_>>());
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
    let (size, config) = (window.size(), window.config());
    let pages = Box::new(Remote::new(Arc::new(SystemFaces)));
    let theme = if args.light || net.settings().is_ok_and(|s| s.light) {
        Theme::Light
    } else {
        Theme::Dark
    };
    let mut shell = Shell::new(size, config, theme, &args.pages, net, pages);
    shell.bring_tabs_back(!args.pages.is_empty());
    shell.be_ready_for_address();
    shell.open_private_windows(|theme| {
        let more: &[&str] = match theme {
            Theme::Light => &["--private", "--light"],
            Theme::Dark => &["--private"],
        };
        px_broker::another::start(more).is_ok()
    });
    shell.open_saved_files(px_broker::outside::hand);
    shell.begin_programs();
    // Without a place of its own the browser does without: each start is a window then.
    if let (Some(place), Some(wake)) = (place, wake)
        && let Ok(links) = Links::open(&place, wake)
    {
        shell.hear_links(links);
    }
    let shell = RefCell::new(shell);
    let ended = run(
        &mut window,
        args.stop,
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
