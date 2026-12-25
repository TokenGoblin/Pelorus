//! What goes over D-Bus: what programs on Linux hear that read windows to somebody, and what
//! comes of their using one (ADR 101), and keys that an input method makes something of
//! (ADR 102). A real X server and real buses, and a desktop that is made here. Skipped, loudly,
//! where there is no Xvfb or no `dbus-daemon`.
//!
//! The bus takes every message apart and drops whoever sends one that is not as it says it is,
//! so that what gets here has been read by somebody else's code as well.

#![cfg(unix)]

use px_display::DisplayEvent;
use px_ui::geom::Rect;
use px_ui::input::Event;
use px_ui::platform::PlatformWindow;
use px_ui::tell::{Amount, Id, Kind, Marks, PAGE, Part, Thing, Told, Tri, Use, WINDOW};
use std::time::Duration;

#[cfg(test)]
mod h {
    use px_display::bus::discover;
    use px_display::bus::line::{Line, Say};
    use px_display::bus::wire::{self, Message, Reader, Writer};
    use px_display::x11::X11Window;
    use px_display::x11::discover::Auth;
    use px_display::{Display, DisplayEvent, WindowOptions};
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::{Duration, Instant};

    static NEXT: AtomicU32 = AtomicU32::new(0);
    const LONG: Duration = Duration::from_secs(20);
    pub const ROOT: &str = "/org/a11y/atspi/accessible/root";
    pub const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";

    /// A program of somebody else's, for as long as the test runs.
    pub struct Program(Child, Vec<std::path::PathBuf>);

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            for file in &self.1 {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    fn started(
        command: &mut Command,
        socket: &str,
        more: Vec<std::path::PathBuf>,
    ) -> Option<Program> {
        let child = command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let program = Program(child, more);
        let since = Instant::now();
        while UnixStream::connect(socket).is_err() {
            if since.elapsed() > LONG {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Some(program)
    }

    fn number() -> u32 {
        std::process::id() % 500 + NEXT.fetch_add(1, Ordering::SeqCst) * 500
    }

    fn screen() -> Option<(Program, String)> {
        let n = 2300 + number();
        let socket = format!("/tmp/.X11-unix/X{n}");
        let mut command = Command::new("Xvfb");
        command.arg(format!(":{n}"));
        command.args(["-screen", "0", "800x600x24", "-nolisten", "tcp", "-noreset"]);
        let files = vec![socket.clone().into(), format!("/tmp/.X{n}-lock").into()];
        Some((started(&mut command, &socket, files)?, socket))
    }

    fn bus() -> Option<(Program, String)> {
        let file = std::env::temp_dir().join(format!("px-bus-{}-{}", std::process::id(), number()));
        let socket = file.to_str()?.to_owned();
        let address = format!("unix:path={socket}");
        let mut command = Command::new("dbus-daemon");
        command.args([
            "--session",
            "--nofork",
            "--nopidfile",
            "--address",
            &address,
        ]);
        Some((started(&mut command, &socket, vec![file])?, address))
    }

    /// Somebody on a bus: what comes that is no answer waits in `heard`.
    pub struct One {
        pub say: Say,
        answers: Receiver<Message>,
        pub heard: Receiver<Message>,
    }

    impl One {
        /// `answer` says what is answered to calls.
        fn on(
            address: &str,
            answer: impl Fn(&Say, &Message) -> Option<Message> + Send + 'static,
        ) -> One {
            let (mut line, say, _) = Line::open(discover::open(address).unwrap()).unwrap();
            let (put, answers) = channel();
            let (put_heard, heard) = channel();
            let speaks = say.clone();
            std::thread::spawn(move || {
                while let Some(m) = line.hear() {
                    match m.kind {
                        wire::Kind::Return | wire::Kind::Error => drop(put.send(m)),
                        wire::Kind::Call => {
                            if let Some(a) = answer(&speaks, &m) {
                                speaks.say(a);
                            }
                            drop(put_heard.send(m));
                        }
                        wire::Kind::Signal => drop(put_heard.send(m)),
                    }
                }
            });
            One {
                say,
                answers,
                heard,
            }
        }

        pub fn ask(&self, call: Message) -> Message {
            let what = format!("{} {}", call.path, call.member);
            let serial = self.say.say(call).unwrap();
            loop {
                let m = self.answers.recv_timeout(LONG).expect(&what);
                if m.answers == serial {
                    let mut all = m.read();
                    all.skip(&m.signature).expect(&what);
                    assert!(all.is_over(), "{what}");
                    return m;
                }
            }
        }

        fn is(&self, name: &str) {
            let bus = "org.freedesktop.DBus";
            let call = Message::call(bus, "/org/freedesktop/DBus", bus, "RequestName");
            let put = |w: &mut Writer| {
                w.str(name);
                w.u32(0);
            };
            assert_eq!(self.ask(call.with("su", put)).read().u32(), Some(1));
        }

        pub fn listens_to(&self, rule: &str) {
            let bus = "org.freedesktop.DBus";
            let call = Message::call(bus, "/org/freedesktop/DBus", bus, "AddMatch");
            self.ask(call.with("s", |w| w.str(rule)));
        }

        /// The next signal of this name: from what, and its detail and numbers.
        pub fn until(&self, name: &str) -> (Message, String, [i32; 2]) {
            loop {
                let m = self.heard.recv_timeout(LONG).expect(name);
                if m.kind == wire::Kind::Signal && m.member == name {
                    let mut r = m.read();
                    let detail = r.str().unwrap_or("").to_owned();
                    let n = [r.i32().unwrap_or(0), r.i32().unwrap_or(0)];
                    return (m, detail, n);
                }
            }
        }
    }

    /// The desktop: who says whether windows are read, and who knows the programs.
    pub struct Desk {
        pub launcher: One,
        pub registry: One,
        pub is_on: Arc<AtomicBool>,
        session: String,
        screen: String,
        _programs: Vec<Program>,
    }

    impl Desk {
        pub fn new() -> Option<Desk> {
            let (Some(screen), Some(session), Some(reading)) = (screen(), bus(), bus()) else {
                eprintln!("SKIPPED: no Xvfb or no dbus-daemon");
                return None;
            };
            let is_on = Arc::new(AtomicBool::new(false));
            let (on, address) = (Arc::clone(&is_on), reading.1.clone());
            let launcher = One::on(&session.1, move |_, m| {
                Some(match m.member.as_str() {
                    "Get" => {
                        let mut r = m.read();
                        let is = r.str()? == "org.a11y.Status"
                            && r.str()? == "IsEnabled"
                            && on.load(Ordering::SeqCst);
                        m.answer().with("v", |w| w.variant("b", |w| w.bool(is)))
                    }
                    "GetAddress" => m.answer().with("s", |w| w.str(&address)),
                    _ => return None,
                })
            });
            launcher.is("org.a11y.Bus");
            let registry = One::on(&reading.1, |_, m| {
                Some(match m.member.as_str() {
                    "Embed" => m.answer().with("(so)", |w| {
                        w.group(|w| {
                            w.str("org.a11y.atspi.Registry");
                            w.str(ROOT);
                        });
                    }),
                    "GetRegisteredEvents" => m.answer().with("a(ss)", |w| w.array(8, |_| {})),
                    _ => return None,
                })
            });
            registry.is("org.a11y.atspi.Registry");
            Some(Desk {
                launcher,
                registry,
                is_on,
                session: session.1,
                screen: screen.1,
                _programs: vec![screen.0, session.0, reading.0],
            })
        }

        pub fn window(&self) -> X11Window {
            let stream = || UnixStream::connect(&self.screen).unwrap();
            let opts = WindowOptions::new("Some", 400, 300);
            let mut w = X11Window::connect(stream(), &Auth::default(), &opts).unwrap();
            let session = discover::open(&self.session).unwrap();
            let sessions = [session, discover::open(&self.session).unwrap()];
            let wake = w.waker((stream(), Auth::default())).unwrap();
            w.join("Some", sessions, wake);
            w
        }

        /// An input method: it composes what is typed in letters, makes one of it at a space, and
        /// says nothing at all of a `z`.
        pub fn method(&self) -> One {
            let composed = std::sync::Mutex::new(String::new());
            let one = One::on(&self.session, move |say, m| {
                let text = |w: &mut Writer, words: &str| {
                    w.variant("(sa{sv}sv)", |w| {
                        w.group(|w| {
                            w.str("IBusText");
                            w.array(8, |_| {});
                            w.str(words);
                            w.variant("s", |w| w.str(""));
                        });
                    });
                };
                let tell = |member: &str| {
                    Message::signal("/context/1", "org.freedesktop.IBus.InputContext", member)
                };
                Some(match m.member.as_str() {
                    "CreateInputContext" => m.answer().with("o", |w| w.str("/context/1")),
                    "ProcessKeyEvent" => {
                        let mut r = m.read();
                        let (sym, _, state) = (r.u32()?, r.u32()?, r.u32()?);
                        let c = char::from_u32(sym).filter(|_| state >> 30 == 0);
                        let mut all = composed.lock().unwrap();
                        let took = match c {
                            Some('z') => return None,
                            Some(c @ 'a'..='y') => {
                                all.push(c);
                                let shown = all.clone();
                                say.say(tell("UpdatePreeditText").with("vub", |w| {
                                    text(w, &shown);
                                    w.u32(1);
                                    w.bool(true);
                                }));
                                true
                            }
                            Some(' ') if !all.is_empty() => {
                                all.clear();
                                say.say(tell("HidePreeditText"));
                                say.say(tell("CommitText").with("v", |w| text(w, "\u{4f60}")));
                                true
                            }
                            _ => false,
                        };
                        m.answer().with("b", |w| w.bool(took))
                    }
                    _ => m.answer(),
                })
            });
            one.is("org.freedesktop.portal.IBus");
            one
        }

        /// Have keys pressed and let go in a window, by their number, as another program does.
        pub fn types(&self, w: &X11Window, keys: &[u8]) {
            use px_display::x11::{conn::Conn, proto};
            let stream = UnixStream::connect(&self.screen).unwrap();
            let mut c = Conn::connect(stream, &Auth::default()).unwrap();
            for (n, key) in keys.iter().enumerate() {
                for code in [proto::EV_KEY_PRESS, proto::EV_KEY_RELEASE] {
                    let mut e = [0u8; 32];
                    (e[0], e[1]) = (code, *key);
                    e[4] = u8::try_from(n * 2).unwrap() + (code - proto::EV_KEY_PRESS);
                    c.send(proto::send_event(w.window_id(), 0, &e)).unwrap();
                }
            }
            c.sync().unwrap();
        }

        pub fn focuses(&self, w: &X11Window) {
            use px_display::x11::{conn::Conn, proto};
            let stream = UnixStream::connect(&self.screen).unwrap();
            let mut c = Conn::connect(stream, &Auth::default()).unwrap();
            let mut e = [0u8; 32];
            e[0] = proto::EV_FOCUS_IN;
            c.send(proto::send_event(w.window_id(), 0, &e)).unwrap();
            c.sync().unwrap();
        }

        pub fn turn(&self, on: bool) {
            self.is_on.store(on, Ordering::SeqCst);
            let of = "org.freedesktop.DBus.Properties";
            let m = Message::signal("/org/a11y/bus", of, "PropertiesChanged");
            let put = |w: &mut Writer| {
                w.str("org.a11y.Status");
                w.array(8, |w| {
                    w.group(|w| {
                        w.str("IsEnabled");
                        w.variant("b", |w| w.bool(on));
                    });
                });
                w.array(4, |_| {});
            };
            self.launcher.say.say(m.with("sa{sv}as", put));
        }

        /// The name of the program that has said that it is there.
        pub fn embedded(&self) -> String {
            loop {
                let m = self.registry.heard.recv_timeout(LONG).expect("no program");
                if m.member == "Embed" {
                    let mut r = m.read();
                    r.group().unwrap();
                    let name = r.str().unwrap().to_owned();
                    assert_eq!(r.str(), Some(ROOT));
                    assert_eq!(name, m.from);
                    return name;
                }
            }
        }
    }

    /// Events of the window, until there is one that is meant.
    pub fn until<T>(w: &mut X11Window, is: impl Fn(&DisplayEvent) -> Option<T>) -> T {
        let since = Instant::now();
        loop {
            for e in w.wait_events(Some(Duration::from_millis(50))).unwrap() {
                if let Some(t) = is(&e) {
                    return t;
                }
            }
            assert!(since.elapsed() < LONG, "nothing happened in the window");
        }
    }

    pub fn things(m: &Message) -> Vec<String> {
        let mut r = m.read();
        let one = |r: &mut Reader<'_>| {
            r.group()?;
            r.str()?;
            r.str().map(str::to_owned)
        };
        r.each(8, one).unwrap_or_else(|| panic!("{m:?}"))
    }

    /// Everything that is in the window as text, by asking for it bit by bit while the window
    /// goes on.
    pub fn outline(one: &One, app: &str, path: &str) -> String {
        let call = |member: &str| Message::call(app, path, ACCESSIBLE, member);
        let role = one
            .ask(call("GetRoleName"))
            .read()
            .str()
            .unwrap()
            .to_owned();
        let name = property(one, app, path, ACCESSIBLE, "Name");
        let mut out = format!("{role} {name}");
        let inner = things(&one.ask(call("GetChildren")));
        if !inner.is_empty() {
            let all: Vec<String> = inner.iter().map(|p| outline(one, app, p)).collect();
            out = format!("{out} [{}]", all.join(", "));
        }
        out
    }

    pub fn property(one: &One, app: &str, path: &str, of: &str, name: &str) -> String {
        let call = Message::call(app, path, "org.freedesktop.DBus.Properties", "Get");
        let put = |w: &mut Writer| {
            w.str(of);
            w.str(name);
        };
        let m = one.ask(call.with("ss", put));
        let mut r = m.read();
        match r.signature() {
            Some("s") => r.str().unwrap().to_owned(),
            Some("i") => r.i32().unwrap().to_string(),
            Some("d") => r.f64().unwrap().to_string(),
            other => panic!("{name}: {other:?} {m:?}"),
        }
    }

    pub fn someone(desk: &Desk) -> One {
        let call = Message::call(
            "org.a11y.Bus",
            "/org/a11y/bus",
            "org.a11y.Bus",
            "GetAddress",
        );
        let asks = One::on(&desk.session, |_, _| None);
        let address = asks.ask(call).read().str().unwrap().to_owned();
        One::on(&address, |_, _| None)
    }
}

fn page(name: &str, on: bool) -> Told {
    let id = |key| Id { whose: 3, key };
    let place = |y| Rect::new(10, y, 100, 20);
    let thing = |key, parent, kind, name: &str, y| Thing {
        id: Id { whose: 3, key },
        parent,
        kind,
        name: name.into(),
        place: place(y),
        ..Thing::default()
    };
    let frame = Thing {
        id: WINDOW,
        kind: Kind::Window,
        place: Rect::new(0, 0, 400, 300),
        ..Thing::default()
    };
    let group = Thing {
        id: PAGE,
        parent: WINDOW,
        place: Rect::new(0, 50, 400, 250),
        ..Thing::default()
    };
    let doc = id(1);
    let mut all = vec![
        frame,
        group,
        thing(1, PAGE, Kind::Document, "Shop", 50),
        thing(2, doc, Kind::Heading(2), name, 60),
        thing(3, id(2), Kind::Text, name, 60),
        thing(4, doc, Kind::Part(Part::Main), "", 80),
        thing(5, id(4), Kind::Button, "Buy", 80),
        thing(6, id(4), Kind::Field, "Name", 100),
        thing(7, id(4), Kind::Check, "Gift", 120),
        thing(8, id(4), Kind::Slider, "Price", 140),
        thing(9, id(4), Kind::Heading(3), "Kind", 160),
        thing(10, id(4), Kind::Field, "Password", 180),
    ];
    for t in &mut all {
        match t.id.key {
            5 => t.is = Marks::PRESSED.with(Marks::STOP),
            6 => {
                (t.value, t.is) = (Some("Añn".into()), Marks::STOP);
                t.caret = Some(if on { [1, 3] } else { [3, 3] });
            }
            7 => {
                t.check = Some(if on { Tri::On } else { Tri::Off });
                t.is = Marks::PRESSED.with(Marks::STOP);
            }
            8 => {
                t.amount = Some(Amount {
                    now: 25_000,
                    least: 0,
                    most: 50_500,
                });
            }
            10 => {
                t.value = Some("\u{2022}\u{2022}".into());
                t.is = Marks::STOP.with(Marks::SECRET);
            }
            _ => {}
        }
    }
    let focus = Some(id(if on { 7 } else { 6 }));
    Told { all, focus }
}

#[test]
fn a_program_that_reads_windows_reads_this_one_and_uses_it() {
    use h::{outline, property, things, until};
    use px_display::Display;
    use px_display::bus::wire::{Message, Writer};

    let Some(desk) = h::Desk::new() else { return };
    let mut w = desk.window();
    let is_heard = |e: &DisplayEvent| matches!(e, DisplayEvent::Ui(Event::Listened)).then_some(());

    // Nobody reads windows on this desktop, and nobody is told of one.
    let events = w.wait_events(Some(Duration::from_millis(300))).unwrap();
    assert!(events.iter().all(|e| is_heard(e).is_none()));
    let mut heard = desk.registry.heard.try_iter();
    assert!(heard.all(|m| m.member != "Embed"));

    // Somebody begins to. That there is a window is said, and what is in it is not asked for.
    desk.turn(true);
    let app = desk.embedded();
    let one = h::someone(&desk);
    assert_eq!(property(&one, &app, h::ROOT, h::ACCESSIBLE, "Name"), "Some");
    let events = w.wait_events(Some(Duration::from_millis(100))).unwrap();
    assert!(events.iter().all(|e| is_heard(e).is_none()));

    // They look into it.
    assert_eq!(
        outline(&one, &app, h::ROOT),
        "application Some [frame Some]"
    );
    until(&mut w, is_heard);
    one.listens_to("type='signal',interface='org.a11y.atspi.Event.Object'");
    one.listens_to("type='signal',interface='org.a11y.atspi.Event.Document'");
    w.tell(page("Shoes", false));
    let (loaded, ..) = one.until("LoadComplete");
    assert_eq!(loaded.path, "/org/a11y/atspi/accessible/3_1");
    assert_eq!(
        outline(&one, &app, h::ROOT),
        "application Some [frame Some [panel  [document web Shop [heading Shoes, landmark  \
         [push button Buy, entry Name, check box Gift, slider Price, heading Kind, \
         password text Password]]]]]"
    );

    // Every heading at once, as one goes from each to the next.
    let path = |key: u64| format!("/org/a11y/atspi/accessible/3_{key}");
    let rule = |role: u32, w: &mut Writer| {
        w.group(|w| {
            w.array(4, |w| (0..2).for_each(|_| w.i32(0)));
            w.i32(1);
            w.array(8, |_| {});
            w.i32(1);
            w.array(4, |w| {
                (0..4).for_each(|n| w.i32(if n == role / 32 { 1 << (role % 32) } else { 0 }));
            });
            w.i32(2);
            w.array(4, |_| {});
            w.i32(1);
            w.bool(false);
        });
    };
    let of = |interface: &str| format!("org.a11y.atspi.{interface}");
    let collection = of("Collection");
    let find = Message::call(&app, &path(1), &collection, "GetMatches").with(
        "(aiia{ss}iaiiasib)uib",
        |w| {
            rule(83, w);
            w.u32(1);
            w.i32(0);
            w.bool(true);
        },
    );
    assert_eq!(things(&one.ask(find)), [path(2), path(9)]);
    let next = Message::call(&app, &path(1), &collection, "GetMatchesFrom");
    let next = next.with("o(aiia{ss}iaiiasib)uuib", |w| {
        w.str(&path(2));
        rule(83, w);
        w.u32(1);
        w.u32(2);
        w.i32(1);
        w.bool(true);
    });
    assert_eq!(things(&one.ask(next)), [path(9)]);

    // Words, where they are, and what is not to be heard.
    let value =
        |key, interface: &str, name: &str| property(&one, &app, &path(key), &of(interface), name);
    assert_eq!(value(6, "Text", "CharacterCount"), "3");
    assert_eq!(value(6, "Text", "CaretOffset"), "3");
    assert_eq!(value(8, "Value", "MaximumValue"), "50.5");
    let text = |key: u64| {
        let call = Message::call(&app, &path(key), &of("Text"), "GetText");
        let m = one.ask(call.with("ii", |w| {
            w.i32(1);
            w.i32(-1);
        }));
        m.read().str().unwrap().to_owned()
    };
    assert_eq!((text(6), text(10)), ("ñn".into(), "\u{2022}".into()));
    let extents = |how: u32| {
        let call = Message::call(&app, &path(5), &of("Component"), "GetExtents");
        let m = one.ask(call.with("u", |w| w.u32(how)));
        let mut r = m.read();
        r.group().unwrap();
        [r.i32(), r.i32(), r.i32(), r.i32()].map(Option::unwrap)
    };
    assert_eq!(extents(1), [10, 80, 100, 20]);
    assert_eq!(extents(2), [0, 0, 100, 20]);

    // Using it.
    let use_it =
        |key: u64, interface: &str, member: &str, types: &str, put: &dyn Fn(&mut Writer)| {
            let call = Message::call(&app, &path(key), interface, member);
            one.ask(call.with(types, put))
        };
    let yes = |m: Message| assert_eq!(m.read().bool(), Some(true), "{m:?}");
    yes(use_it(5, &of("Action"), "DoAction", "i", &|w| w.i32(0)));
    yes(use_it(
        6,
        &of("EditableText"),
        "SetTextContents",
        "s",
        &|w| w.str("Bo"),
    ));
    yes(use_it(7, &of("Component"), "GrabFocus", "", &|_| {}));
    use_it(8, "org.freedesktop.DBus.Properties", "Set", "ssv", &|w| {
        w.str("org.a11y.atspi.Value");
        w.str("CurrentValue");
        w.variant("d", |w| w.f64(35.5));
    });
    let mut used = Vec::new();
    while used.len() < 4 {
        for e in w.wait_events(Some(Duration::from_secs(10))).unwrap() {
            if let DisplayEvent::Ui(Event::Used(id, how)) = e {
                used.push((id.key, how));
            }
        }
    }
    assert_eq!(
        used,
        [
            (5, Use::Press),
            (6, Use::Fill("Bo".into())),
            (7, Use::Focus),
            (8, Use::Amount(35_500))
        ]
    );
    let refused = |key: u64, interface: &str, member: &str| {
        let m = use_it(key, interface, member, "i", &|w| w.i32(0));
        m.error.rsplit('.').next().unwrap_or("").to_owned()
    };
    assert_eq!(refused(2, &of("Action"), "DoAction"), "UnknownMethod");
    assert_eq!(refused(99, &of("Action"), "DoAction"), "UnknownObject");

    // What is another now is heard of.
    w.tell(page("Good shoes", true));
    let (m, detail, _) = one.until("PropertyChange");
    assert_eq!((m.path, detail.as_str()), (path(2), "accessible-name"));
    let (m, detail, n) = one.until("TextChanged");
    assert_eq!((m.path, detail.as_str(), n), (path(2), "delete", [0, 1]));
    let (m, _, n) = one.until("TextCaretMoved");
    assert_eq!((m.path, n), (path(6), [3, 0]));
    let mut states = Vec::new();
    for _ in 0..3 {
        let (m, detail, [is, _]) = one.until("StateChanged");
        states.push(format!(
            "{} {detail} {is}",
            m.path.rsplit("/").next().unwrap()
        ));
    }
    assert_eq!(states, ["3_7 checked 1", "3_6 focused 0", "3_7 focused 1"]);

    // Nobody reads any more: the program is off that bus.
    one.listens_to(&format!(
        "type='signal',member='NameOwnerChanged',arg0='{app}'"
    ));
    desk.turn(false);
    one.until("NameOwnerChanged");
    // And somebody does again.
    desk.turn(true);
    let app = desk.embedded();
    assert!(outline(&one, &app, h::ROOT).contains("heading Good shoes"));
}

#[test]
fn an_input_method_has_the_keys_first_and_nothing_is_lost_without_it() {
    use px_display::Display;
    use px_ui::input::Preedit;

    let Some(desk) = h::Desk::new() else { return };
    let mut w = desk.window();
    // Everything that is typed and composed, until nothing comes for a while.
    let typed = |w: &mut px_display::x11::X11Window, for_ms: u64| {
        let mut out = String::new();
        loop {
            let events = w.wait_events(Some(Duration::from_millis(for_ms))).unwrap();
            if events.is_empty() {
                return out;
            }
            for e in events {
                match e {
                    DisplayEvent::Ui(Event::Text(t)) => out += &t,
                    DisplayEvent::Ui(Event::Preedit(Some(Preedit { text }))) => {
                        out += &format!("[{text}]");
                    }
                    DisplayEvent::Ui(Event::Preedit(None)) => out += "[]",
                    _ => {}
                }
            }
        }
    };
    let (n, i, space, two, z) = (57, 31, 65, 11, 52);

    // There is none.
    desk.focuses(&w);
    w.set_ime_allowed(true);
    desk.types(&w, &[n, i]);
    assert_eq!(typed(&mut w, 200), "ni");

    let method = desk.method();
    let heard = |name: &str| loop {
        let m = method
            .heard
            .recv_timeout(Duration::from_secs(20))
            .expect(name);
        if m.member == name {
            break m;
        }
    };
    heard("CreateInputContext");
    assert_eq!(heard("SetCapabilities").read().u32(), Some(9));
    heard("FocusIn");
    heard("SetCursorLocation");
    desk.types(&w, &[n, i, space, two]);
    assert_eq!(typed(&mut w, 300), "[n][ni][]\u{4f60}2");
    w.set_ime_cursor_area(Rect::new(40, 60, 1, 20));
    let m = heard("SetCursorLocation");
    let mut r = m.read();
    let mut at = || r.i32().unwrap();
    assert_eq!([at(), at(), at(), at()], [40, 60, 1, 20]);

    // One that says nothing holds nobody up for long, and what was typed is there in order.
    desk.types(&w, &[two, z, two]);
    assert_eq!(typed(&mut w, 1200), "2z2");
    desk.types(&w, &[n]);
    assert_eq!(typed(&mut w, 200), "n");

    // Where nobody is to see what is typed it is not asked.
    w.set_ime_allowed(false);
    heard("FocusOut");
    desk.types(&w, &[n, two]);
    assert_eq!(typed(&mut w, 200), "n2");
    assert!(
        method
            .heard
            .try_iter()
            .all(|m| m.member != "ProcessKeyEvent")
    );

    // And it goes in the middle of something.
    w.set_ime_allowed(true);
    heard("FocusIn");
    desk.types(&w, &[n]);
    assert_eq!(typed(&mut w, 200), "[n]");
    method.say.end();
    assert_eq!(typed(&mut w, 300), "[]");
    desk.types(&w, &[n]);
    assert_eq!(typed(&mut w, 200), "n");
}
