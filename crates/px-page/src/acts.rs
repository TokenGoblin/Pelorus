//! What the reader does, as the page's scripts are told of it, and what the scripts want
//! done.
//!
//! Every act is told first and done after, unless a script answered for it
//! (`preventDefault`). What a click does is done here ([`View::activate`]) wherever the
//! click came from: the pointer, a key, or a script.

use std::time::{Duration, Instant};

use px_css::controls::Focus;
use px_dom::form::Kind;
use px_dom::{Node, NodeId};
use px_ipc::page::{
    Beneath, FromPage, Input, ItemText, Keep, Key, LockThere, LockWish, Mods, Other, Pointer, Raw,
    Shelved, ShortText, Store, Stroke, UrlText, Whom,
};
use px_layout::scroll::Positions;
use px_script::{Ask, Fired, Member, Target, Writing};
use px_ui::input::Modifiers;
use px_websec::reference::percent_decode;
use px_websec::storage;

use crate::forms::{Did, News};
use crate::live::{P, at_of};
use crate::page::{Link, common_target};
use crate::view::View;

/// How long something is not scrolled any further before it is at rest.
const RESTS: Duration = Duration::from_millis(100);

/// Two presses this close in time and place are one that counts double.
const DOUBLE: Duration = Duration::from_millis(500);
const NEAR: i32 = 3;
/// How often in a row scripts are heard before everything else has its turn.
const PATIENCE: usize = 64;

/// What the scripts of a page have been told.
#[derive(Default)]
pub(crate) struct Acts {
    /// Where the keyboard is, if it was told.
    pub keys: Option<px_ipc::page::Keys>,
    /// The element under the pointer.
    over: Option<NodeId>,
    /// The one it was pressed on.
    down: Option<NodeId>,
    /// The last press, and how many in a row.
    last: Option<(P, Instant, u32)>,
    /// A script answered for the last key, so the text that comes of it goes nowhere.
    quiet: bool,
    /// The page took the press as the pointer's, and is told of no mouse until it is over.
    muted: bool,
    /// What the reader is typing into a field, for the page to be told how it came to be.
    pub typed: Option<Writing>,
    /// The element that has the pointer to itself, and the one that had it when the button
    /// was let go, for the click.
    caught: Option<NodeId>,
    let_go_on: Option<NodeId>,
    /// Where the page was last told that the pointer is.
    told_at: Option<(f64, f64)>,
    scroll: Positions,
    /// What was scrolled, or the page, and when that was last: nobody has been told yet that
    /// it is at its end.
    scrolled: Vec<(Option<NodeId>, Instant)>,
}

impl Acts {
    /// Whether a script has already answered for this.
    pub fn keeps(&self, input: &Input) -> bool {
        self.quiet && matches!(input, Input::Text(_))
    }
}

/// Unmodified, bubbling, and not to be stopped.
fn told(interface: &'static str, kind: &str) -> Fired {
    Fired {
        interface,
        bubbles: true,
        ..Fired::plain(kind)
    }
}

fn with_mods(e: Fired, m: Mods) -> Fired {
    e.with("ctrlKey", Member::Flag(m.ctrl))
        .with("shiftKey", Member::Flag(m.shift))
        .with("altKey", Member::Flag(m.alt))
        .with("metaKey", Member::Flag(m.meta))
}

/// What pages call the keys that type something, by where they are on the keyboard: those that
/// are in a row each, from this number on.
const PLACES: [(u8, &str); 12] = [
    (
        2,
        "Digit1 Digit2 Digit3 Digit4 Digit5 Digit6 Digit7 Digit8 Digit9 Digit0 Minus Equal",
    ),
    (
        16,
        "KeyQ KeyW KeyE KeyR KeyT KeyY KeyU KeyI KeyO KeyP BracketLeft BracketRight Enter",
    ),
    (29, "ControlLeft"),
    (
        30,
        "KeyA KeyS KeyD KeyF KeyG KeyH KeyJ KeyK KeyL Semicolon Quote Backquote",
    ),
    (42, "ShiftLeft"),
    (
        43,
        "Backslash KeyZ KeyX KeyC KeyV KeyB KeyN KeyM Comma Period Slash ShiftRight",
    ),
    (55, "NumpadMultiply AltLeft"),
    (
        71,
        "Numpad7 Numpad8 Numpad9 NumpadSubtract Numpad4 Numpad5 Numpad6 NumpadAdd Numpad1 \
          Numpad2 Numpad3 Numpad0 NumpadDecimal",
    ),
    (86, "IntlBackslash"),
    (96, "NumpadEnter ControlRight NumpadDivide"),
    (100, "AltRight"),
    (125, "MetaLeft MetaRight"),
];

fn code_at(place: u8) -> Option<&'static str> {
    let (first, row) = PLACES.iter().rev().find(|(first, _)| *first <= place)?;
    row.split_whitespace().nth(usize::from(place - first))
}

/// The number that old pages know a key by which is there on an American keyboard.
fn number_at(code: &str) -> u32 {
    let letter = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"));
    if let Some(c) = letter.and_then(|l| l.chars().next()) {
        return u32::from(c);
    }
    match code {
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        "IntlBackslash" => 226,
        _ => 0,
    }
}

/// What a key is called: `key`, `code` and the number old pages go by.
fn names_of(key: Key, mods: Mods, stroke: Stroke) -> (String, String, u32) {
    let (name, code, number) = names_of_key(key);
    let code = code_at(stroke.place).map_or(code, str::to_owned);
    let Key::Char(c) = key else {
        return (name, code, number);
    };
    let typed = stroke.types.unwrap_or_else(|| {
        // Nobody says what it types: a letter is a large one with shift.
        let mut large = c.to_uppercase();
        let large = large.next().filter(|_| large.next().is_none());
        large.filter(|_| mods.shift).unwrap_or(c)
    });
    let number = match code.strip_prefix("Numpad") {
        Some(n) if c.is_ascii_digit() => n.parse().map_or(number, |n: u32| 96 + n),
        // A letter that no old page knows has the number of the key that it is on.
        _ if number == 0 => number_at(&code),
        _ => number,
    };
    (typed.to_string(), code, number)
}

fn names_of_key(key: Key) -> (String, String, u32) {
    let named = |n: &str, code: u32| (n.to_owned(), n.to_owned(), code);
    match key {
        Key::Char(c) => {
            let up = c.to_ascii_uppercase();
            let (code, number) = match up {
                'A'..='Z' => (format!("Key{up}"), u32::from(up)),
                '0'..='9' => (format!("Digit{up}"), u32::from(up)),
                ' ' => ("Space".to_owned(), 32),
                ';' | ':' => ("Semicolon".to_owned(), 186),
                '=' | '+' => ("Equal".to_owned(), 187),
                ',' | '<' => ("Comma".to_owned(), 188),
                '-' | '_' => ("Minus".to_owned(), 189),
                '.' | '>' => ("Period".to_owned(), 190),
                '/' | '?' => ("Slash".to_owned(), 191),
                '`' | '~' => ("Backquote".to_owned(), 192),
                '[' | '{' => ("BracketLeft".to_owned(), 219),
                '\\' | '|' => ("Backslash".to_owned(), 220),
                ']' | '}' => ("BracketRight".to_owned(), 221),
                '\'' | '"' => ("Quote".to_owned(), 222),
                _ => (String::new(), 0),
            };
            (c.to_string(), code, number)
        }
        Key::Enter => named("Enter", 13),
        Key::Escape => named("Escape", 27),
        Key::Backspace => named("Backspace", 8),
        Key::Delete => named("Delete", 46),
        Key::Tab => named("Tab", 9),
        Key::Left => named("ArrowLeft", 37),
        Key::Right => named("ArrowRight", 39),
        Key::Up => named("ArrowUp", 38),
        Key::Down => named("ArrowDown", 40),
        Key::Home => named("Home", 36),
        Key::End => named("End", 35),
        Key::PageUp => named("PageUp", 33),
        Key::PageDown => named("PageDown", 34),
        Key::F(n) => named(&format!("F{n}"), 111 + u32::from(n)),
        Key::Shift => ("Shift".to_owned(), "ShiftLeft".to_owned(), 16),
        Key::Control => ("Control".to_owned(), "ControlLeft".to_owned(), 17),
        Key::Alt => ("Alt".to_owned(), "AltLeft".to_owned(), 18),
        Key::Meta => ("Meta".to_owned(), "MetaLeft".to_owned(), 91),
        Key::Menu => named("ContextMenu", 93),
    }
}

fn store_from(store: Store) -> storage::Store {
    match store {
        Store::Tab => storage::Store::Tab,
        Store::Site => storage::Store::Site,
    }
}

fn store_of(store: storage::Store) -> Store {
    match store {
        storage::Store::Tab => Store::Tab,
        storage::Store::Site => Store::Site,
    }
}

/// What a script did to what is kept, for the window. `None` when it does not fit in a
/// message, which what fits in an area does.
fn said_of(change: storage::Change) -> Option<Keep> {
    let text = |t| ItemText::new(t).ok();
    Some(match change {
        storage::Change::Set { name, value } => Keep::Set {
            name: text(name)?,
            value: text(value)?,
        },
        storage::Change::Remove { name } => Keep::Remove { name: text(name)? },
        storage::Change::Clear => Keep::Clear,
    })
}

impl View {
    /// Something of a database of the site ([`px_script::Host::shelf`]).
    pub(crate) fn shelf(&mut self, name: &str, why: Shelved, steps: &[u8], last: bool) {
        let what = match why {
            Shelved::Whole => px_script::Shelf::Whole,
            Shelved::Others => px_script::Shelf::Others,
            Shelved::Yours => px_script::Shelf::Yours,
        };
        self.with_scripts(|h| h.shelf(name, what, steps, last));
    }

    /// Another page of the site says something on a channel. One that is put aside does not
    /// hear it, now or later.
    pub(crate) fn broadcast(&mut self, name: &str, data: &[u8]) {
        if !self.is_asleep() {
            self.with_scripts(|h| h.broadcast(name, data));
        }
    }

    /// It has a lock that it asked for, or has it not.
    pub(crate) fn locked(&mut self, number: u32, got: bool) {
        self.with_scripts(|h| h.locked(number, got));
    }

    /// Which locks there are in the site.
    pub(crate) fn locks(&mut self, all: Vec<LockThere>) {
        let all: Vec<px_script::LockThere> = all
            .into_iter()
            .map(|l| px_script::LockThere {
                name: l.name.into_string(),
                shared: l.shared,
                held: l.held,
                who: l.whose,
            })
            .collect();
        self.with_scripts(|h| h.locks(&all));
    }

    /// Another page of the site changed what is kept.
    pub(crate) fn kept(&mut self, store: Store, change: Keep, by: &str) {
        let store = store_from(store);
        let change = match change {
            Keep::Set { name, value } => storage::Change::Set {
                name: name.into_string(),
                value: value.into_string(),
            },
            Keep::Remove { name } => storage::Change::Remove {
                name: name.into_string(),
            },
            Keep::Clear => storage::Change::Clear,
        };
        if let Some(kept) = &mut self.live.kept {
            kept.changed(store, &change);
        }
        // One that is put aside is not told, now or later.
        let tell = !self.is_asleep();
        self.with_scripts(|h| h.storage_changed(store, &change, by, tell));
    }

    pub(crate) fn had_its_turn(&mut self, store: Store) {
        let store = store_from(store);
        if let Some(kept) = &mut self.live.kept {
            kept.had_its_turn(store);
        }
        if let Some(s) = &mut self.scripts {
            s.host_mut().had_its_turn(store);
        }
    }

    /// A window as the window knows it: a frame that it was not told of yet it is told of
    /// first.
    fn said_of(&mut self, whom: px_script::Whom) -> Option<Whom> {
        use px_script::Whom as W;
        Some(match whom {
            W::Own => Whom::Own,
            W::Around(n) => Whom::Around(n),
            W::Known(n) => Whom::Known(n),
            W::Beside => Whom::Beside,
            W::Opened(n) => Whom::Opened(n),
            W::Opener => Whom::Opener,
            W::Frame(node) => {
                if self.live.frames_old {
                    self.see_to_frames();
                }
                Whom::Frame(self.live.frames.number_of(node)?)
            }
        })
    }

    /// Another page has sent this one a message.
    pub(crate) fn posted(&mut self, by: Whom, of: &str, data: &[u8]) {
        use px_script::Whom as W;
        let by = match by {
            Whom::Own | Whom::Beside | Whom::Called => W::Own,
            Whom::Around(n) => W::Around(n),
            Whom::Known(n) => W::Known(n),
            Whom::Opened(n) => W::Opened(n),
            Whom::Opener => W::Opener,
            Whom::Frame(no) => match self.live.frames.node_of(no) {
                Some(node) => W::Frame(node),
                None => return,
            },
        };
        let mut all = std::mem::take(&mut self.posted);
        let data = if all.is_empty() {
            data
        } else {
            all.extend_from_slice(data);
            &all
        };
        if self.load.hears_later(data) {
            return;
        }
        self.with_scripts(|h| h.posted(by, of, data));
    }

    /// A window that the page has to do with is not there any more.
    pub(crate) fn window_closed(&mut self, whom: Whom) {
        use px_script::Whom as W;
        let whom = match whom {
            Whom::Opened(n) => {
                // One that the window never opened has its page here still.
                drop(crate::kin::taken_window(&self.means.kin, self.id, n));
                W::Opened(n)
            }
            Whom::Opener => W::Opener,
            _ => return,
        };
        self.with_scripts(|h| h.window_closed(whom));
    }

    // -- what the scripts want done -------------------------------------------------

    /// Do what the scripts asked for, and what that leads to.
    pub(crate) fn obey(&mut self) {
        // Not again from within: whoever is at it goes on until there is nothing left.
        if std::mem::replace(&mut self.obeying, true) {
            return;
        }
        for _ in 0..PATIENCE {
            self.live.tell_cookies(self.id, &mut self.out);
            self.tell_focus();
            self.loading(|l, cx| l.see_asked_pictures(cx));
            let asks = self.scripts.as_mut().map(|s| s.host_mut().take_asks());
            let asks = asks.unwrap_or_default();
            if asks.is_empty() {
                break;
            }
            for ask in asks {
                self.do_what(ask);
            }
        }
        self.live.res.gone.clear();
        self.obeying = false;
    }

    fn do_what(&mut self, ask: Ask) {
        let page = self.id;
        let to = |address: String| UrlText::new(address).ok();
        if self.load.is_work()
            && matches!(
                ask,
                Ask::Go { .. } | Ask::Reload | Ask::Travel(_) | Ask::Rewrite
            )
        {
            // A worker is where it is.
            return;
        }
        match ask {
            Ask::Script {
                node,
                address,
                ordered,
            } => self.loading(|l, cx| l.add_script(node, &address, ordered, cx)),
            Ask::ModuleScript { node, id, ordered } => {
                self.loading(|l, cx| l.add_module_script(node, id, ordered, cx));
            }
            Ask::Module(import) => self.loading(|l, cx| l.fetch_module(*import, cx)),
            Ask::Picture { node } => self.loading(|l, cx| l.picture_changed(node, cx)),
            Ask::Open {
                number,
                address,
                name,
            } => {
                if let Some(address) = to(address) {
                    self.out.push(FromPage::Open {
                        page,
                        number,
                        address,
                        name: ShortText::truncated(name),
                    });
                }
            }
            Ask::Close { to: whom } => {
                if let Some(whom) = self.said_of(whom) {
                    self.out.push(FromPage::Close { page, whom });
                }
            }
            Ask::Go {
                address,
                replace,
                to: whom,
            } => {
                if self.save_made(&address, None) {
                    return;
                }
                let whom = self.said_of(whom);
                if let (Some(address), Some(whom)) = (to(address), whom) {
                    self.out.push(FromPage::Go {
                        page,
                        address,
                        replace,
                        whom,
                    });
                }
            }
            Ask::Post {
                to: whom,
                meant_for,
                data,
            } => {
                let meant_for = ShortText::new(meant_for).ok();
                if let (Some(whom), Some(meant_for)) = (self.said_of(whom), meant_for)
                    && let Some((mut before, data)) = crate::files::in_pieces(page, data)
                {
                    self.out.append(&mut before);
                    self.out.push(FromPage::Post {
                        page,
                        whom,
                        meant_for,
                        data,
                    });
                }
            }
            Ask::Quiet => {
                self.refers(Some(px_websec::referrer::ReferrerPolicy::NoReferrer));
            }
            Ask::Reload => self.out.push(FromPage::Reload { page }),
            Ask::Clip(text) => self.out.push(FromPage::Clip {
                page,
                text: px_ipc::page::LongText::truncated(text),
            }),
            Ask::Travel(by) => self.out.push(FromPage::Travel { page, by }),
            Ask::Moved {
                address,
                replace,
                old,
                mark,
            } => {
                self.load.address.clone_from(&address);
                self.live.goes_by(&address);
                self.mark = Some(mark);
                let Some(whole) = to(address.clone()) else {
                    return;
                };
                self.out.push(FromPage::Moved {
                    page,
                    address: whole,
                    replace,
                    mark,
                });
                if let Some(old) = old {
                    let fragment = address.split_once('#').map(|(_, f)| f.to_owned());
                    self.live.go_to(Some(fragment.unwrap_or_default()));
                    self.with_scripts(|h| h.hash_changed(&old, &address));
                }
            }
            Ask::Fire { node, event } => {
                self.with_scripts(|h| h.fire(Target::Node(node), &Fired::plain(event)));
            }
            Ask::Tell { node, event } => {
                self.with_scripts(|h| h.fire(Target::Node(node), &event));
            }
            Ask::Message => {
                self.with_scripts(px_script::Host::message);
            }
            Ask::Keep { store, change } => {
                if let Some(change) = said_of(change) {
                    let store = store_of(store);
                    self.out.push(FromPage::Keep {
                        page,
                        store,
                        change,
                    });
                }
            }
            Ask::Work(worked) => self.begin_work(*worked),
            Ask::Unwork { node } => self.end_work(node),
            Ask::Shelf { name } => {
                let name = ShortText::truncated(name);
                self.out.push(FromPage::Shelf { page, name });
            }
            Ask::Shelve { name, steps } => {
                let name = ShortText::truncated(name);
                let mut left = steps.len();
                for steps in steps {
                    left -= 1;
                    if let Ok(steps) = Raw::new(steps) {
                        let (name, last) = (name.clone(), left == 0);
                        self.out.push(FromPage::Shelve {
                            page,
                            name,
                            steps,
                            last,
                        });
                    }
                }
            }
            Ask::Broadcast { name, data } => {
                if let (Ok(name), Ok(data)) = (ShortText::new(name), Raw::new(data)) {
                    self.out.push(FromPage::Broadcast { page, name, data });
                }
            }
            Ask::Lock {
                number,
                name,
                shared,
                wish,
            } => match ShortText::new(name) {
                Ok(name) => self.out.push(FromPage::Lock {
                    page,
                    number,
                    name,
                    shared,
                    wish: match wish {
                        px_script::LockWish::Wait => LockWish::Wait,
                        px_script::LockWish::IfFree => LockWish::IfFree,
                        px_script::LockWish::Take => LockWish::Take,
                    },
                }),
                // Nobody has one with a name like that.
                Err(_) => self.locked(number, false),
            },
            Ask::Unlock { number } => self.out.push(FromPage::Unlock { page, number }),
            Ask::Locks => self.out.push(FromPage::Locks { page }),
            Ask::Written => self.loading(crate::load::Load::is_written),
            Ask::Focus { frame } => {
                let to = match frame {
                    None => Some(px_ipc::page::Focus::Own),
                    Some(n) => self
                        .live
                        .frames
                        .number_of(n)
                        .map(px_ipc::page::Focus::Frame),
                };
                if let Some(to) = to {
                    self.say_focus(to);
                }
            }
            Ask::Print => self.asks_to_print(),
            Ask::Rewrite => {
                let text = self.scripts.as_mut().map(|s| s.host_mut().take_written());
                let kept = self.scripts.as_mut().map(|s| s.host_mut().take_stores());
                self.live.kept = kept.flatten();
                self.scripts = None;
                self.loading(|l, cx| l.begin_again(text.unwrap_or_default(), cx));
            }
            Ask::Submit(sending) => self.send(*sending),
            Ask::Activate { node } => self.activate(node, None),
            Ask::Show { node } => {
                if !self.choose(node) {
                    self.fill_in(|f, _| f.open_menu(node));
                }
            }
            Ask::Fetch(asked) => self.loading(|l, cx| l.fetch(*asked, cx)),
            Ask::Forget { id } => self.loading(|l, cx| l.forget(id, cx)),
            Ask::Talk {
                id,
                address,
                protocols,
            } => self.loading(|l, cx| l.talk(id, address, protocols, cx)),
            Ask::Say { id, word, bytes } => self.loading(|l, cx| l.say(id, word, &bytes, cx)),
        }
    }

    // -- what a click does --------------------------------------------------------

    /// Have something clicked by a key, or because its label was.
    pub(crate) fn click_on(&mut self, node: NodeId) {
        let event = Fired::of("PointerEvent", "click");
        if let Some(Some(does)) = self.with_scripts(|h| h.click(node, &event)) {
            self.activate(does, None);
        }
    }

    /// Do what an element does when it is clicked: at a point of the page area, or by
    /// other means.
    pub(crate) fn activate(&mut self, node: NodeId, point: Option<P>) {
        if self.choose(node) {
            return;
        }
        let Some(doc) = &self.live.doc else { return };
        let (link, label) = {
            let arena = doc.arena.borrow();
            let Some(n) = arena.get(node) else { return };
            let link = n.is_html("a") || n.is_html("area");
            let link = n.attribute("href").filter(|_| link).map(|href| Link {
                href: href.to_owned(),
                target: match n.attribute("target") {
                    Some(t) => t.to_owned(),
                    None => common_target(&arena),
                },
                save: n.attribute("download").map(str::to_owned),
                refers: crate::page::refers_of(n),
            });
            (link, n.is_html("label"))
        };
        if let Some(link) = link {
            self.follow(link);
            return;
        }
        let known = self.live.controls().map(|f| f.forms());
        if label {
            let control = known.and_then(|f| f.touched_by(node));
            if let Some(control) = control {
                if point.is_some() {
                    self.fill_in(|f, _| f.focus_labelled(control));
                }
                self.click_on(control);
            }
            return;
        }
        let control = known.and_then(|f| f.get(node));
        let control = control.map(|c| (c.kind, c.form, c.disabled));
        match control {
            Some((_, _, true)) => {}
            Some((Kind::Button, ..) | (Kind::Submit | Kind::Image, None, _))
                if self.with_scripts(|h| h.command(node)) == Some(true) => {}
            Some((Kind::Submit | Kind::Image, Some(form), _)) => {
                let at = self.within(node, point);
                self.submit(form, Some(node), at);
            }
            Some((Kind::Reset, Some(form), _)) => {
                let event = Fired::of("Event", "reset");
                let goes = self.with_scripts(|h| h.fire(Target::Node(form), &event));
                if goes != Some(false) {
                    self.fill_in(|f, at| f.act(node, at));
                }
            }
            _ => {
                self.fill_in(|f, at| f.act(node, at));
            }
        }
    }

    /// A point of the page area from the corner of what is in a control.
    fn within(&mut self, node: NodeId, point: Option<P>) -> P {
        let slot = point.zip(self.fill(|_, at| at.slot(node)).flatten());
        slot.map_or((0, 0), |(p, s)| {
            (
                p.0 - s.content.x.to_nearest_px(),
                p.1 - s.content.y.to_nearest_px(),
            )
        })
    }

    /// Send a form as the reader does: when it can go as it is filled in, and the page
    /// lets it.
    pub(crate) fn submit(&mut self, form: NodeId, by: Option<NodeId>, at: P) {
        self.live.controls();
        let unready = self.live.filling.as_ref();
        let unready = unready.map(|f| f.forms().unready(form, by));
        if let Some(wrong) = unready.filter(|w| !w.is_empty()) {
            // The page may say in its own way what is wrong.
            let all = wrong.clone();
            let left = self.with_scripts(|h| h.are_wrong(all)).unwrap_or(wrong);
            self.live.controls();
            if let (Some(first), Some(f)) = (left.first(), self.live.filling.as_mut()) {
                f.complain(*first);
            }
            self.live.restyle();
            return;
        }
        if self.with_scripts(|h| h.may_submit(form, by)) == Some(false) {
            return;
        }
        self.live.controls();
        let filling = self.live.filling.as_ref();
        if filling.is_some_and(|f| f.forms().answers_dialog(form, by)) {
            self.with_scripts(|h| h.answer_dialog(form, by));
        } else {
            self.send_form(form, by, at);
        }
    }

    /// Send a form that may go, once the page has seen what it sends.
    fn send_form(&mut self, form: NodeId, by: Option<NodeId>, at: P) {
        if self.live.gathering {
            return;
        }
        let Some(forms) = self.live.filling.as_ref().map(|f| f.forms().clone()) else {
            return;
        };
        self.live.gathering = true;
        let sending = forms.submission_with(form, by, at, |sent| {
            let same = self.scripts.is_none().then(|| sent.clone());
            same.or_else(|| self.with_scripts(|h| h.may_add(form, sent)))
                .unwrap_or_default()
        });
        self.live.gathering = false;
        if let Some(s) = sending {
            self.send(s);
        }
    }

    /// Run what a `javascript:` address says.
    pub(crate) fn run_address(&mut self, href: &str) {
        let text = href.split_once(':').map_or("", |(_, t)| t);
        let text = percent_decode(text).unwrap_or_else(|| text.to_owned());
        if self.live.res.rules.allows_address(&text) {
            self.with_scripts(|h| h.eval(&text));
        }
    }

    // -- what the reader does -------------------------------------------------------

    /// Tell the page that the keyboard is at something else now.
    fn tell_focus(&mut self) {
        let now = self.live.filling.as_ref().and_then(|f| f.focus());
        let now = now.map(|f: Focus| f.node);
        let before = std::mem::replace(&mut self.live.told_focus, now);
        if before != now {
            self.with_scripts(|h| h.focus_moved(before, now));
        }
    }

    /// Tell the page what the reader has done to its controls and sections.
    pub(crate) fn tell_of_changes(&mut self) {
        let news = self.live.filling.as_mut().map(|f| f.take_news());
        let folded = std::mem::take(&mut self.live.folded);
        if self.scripts.is_none() {
            return;
        }
        for n in news.unwrap_or_default() {
            let (node, event) = match n {
                News::Input(n) => {
                    let e = told("InputEvent", "input");
                    (
                        n,
                        self.acts.typed.as_ref().map_or(e.clone(), |w| w.told(&e)),
                    )
                }
                News::Change(n) => (n, told("Event", "change")),
            };
            self.with_scripts(|h| h.fire(Target::Node(node), &event));
        }
        for node in folded {
            let doc = self.live.doc.as_ref();
            let open = doc.is_some_and(|d| d.arena.borrow().attribute(node, "open").is_some());
            self.with_scripts(|h| {
                h.changed();
                h.fire(Target::Node(node), &px_script::unfolded(open))
            });
        }
        self.tell_focus();
    }

    pub(crate) fn tell_of_scrolling(&mut self) {
        // What has moved since the page was told is not over, however long that took.
        let over = |(n, at): &(Option<NodeId>, Instant)| {
            at.elapsed() >= RESTS
                && !self.live.glides(*n)
                && at_of(&self.acts.scroll, *n) == at_of(&self.live.scroll, *n)
        };
        let (ended, on) = self.acts.scrolled.iter().copied().partition(over);
        self.acts.scrolled = on;
        let ended: Vec<(Option<NodeId>, Instant)> = ended;
        for (node, _) in ended {
            let (at, event) = match node {
                Some(n) => (Target::Node(n), Fired::plain("scrollend")),
                None => (Target::Document, told("Event", "scrollend")),
            };
            self.with_scripts(|h| h.fire(at, &event));
        }
        if self.scripts.is_none() || self.acts.scroll == self.live.scroll {
            return;
        }
        let old = std::mem::replace(&mut self.acts.scroll, self.live.scroll.clone());
        let new = &self.live.scroll;
        let moved: Vec<NodeId> = new
            .boxes
            .iter()
            .filter(|(n, at)| old.boxes.get(n).copied().unwrap_or_default() != **at)
            .map(|(n, _)| *n)
            .collect();
        let top = (old.document != new.document).then_some(None);
        for at in top.into_iter().chain(moved.iter().map(|n| Some(*n))) {
            self.acts.scrolled.retain(|s| s.0 != at);
            self.acts.scrolled.push((at, Instant::now()));
        }
        if old.document != new.document {
            let event = told("Event", "scroll");
            self.with_scripts(|h| h.fire(Target::Document, &event));
        }
        for node in moved {
            self.with_scripts(|h| h.fire(Target::Node(node), &Fired::plain("scroll")));
        }
    }

    /// How long until what was scrolled is taken to be at rest.
    pub(crate) fn scrolling_ends(&self) -> Option<Duration> {
        let all = self.acts.scrolled.iter();
        all.map(|(_, at)| RESTS.saturating_sub(at.elapsed())).min()
    }

    /// The element of the document that the pointer is on.
    pub(crate) fn under(&mut self, point: P) -> Option<NodeId> {
        let (w, h) = self.view();
        if !(0..w).contains(&point.0) || !(0..h).contains(&point.1) {
            return None;
        }
        // An open menu is over the page.
        if self.fill(|f, at| f.covers(point, at)) == Some(true) {
            return None;
        }
        let on = self.live.element_at(self.live.node_at(point)?)?;
        let laid = self.live.laid.as_ref()?;
        let name = laid.kept.arena.get(on).and_then(|n| n.element_name());
        if !name.is_some_and(|n| &*n.ns == px_dom::SVG) {
            return Some(on);
        }
        let zoom = f64::from(self.live.sight().zoom.max(1)) / 100.0;
        // The middle of the dot.
        let at = [point.0, point.1].map(|n| (f64::from(n) + 0.5) / zoom);
        let shape = self.with_scripts(|h| h.shape_at(on, (at[0], at[1])));
        Some(shape.flatten().unwrap_or(on))
    }

    /// A point of the window as the page counts.
    fn in_page(&self, (x, y): P) -> (f64, f64) {
        // In whole pixels, as everywhere: parts of one would tell how large the screen has it.
        let zoom = f64::from(self.live.sight().zoom.max(1)) / 100.0;
        let own = |n: i32| (f64::from(n) / zoom).floor();
        (own(x), own(y))
    }

    pub(crate) fn mouse(&self, e: Fired, (x, y): P, mods: Mods, pressed: bool) -> Fired {
        let (x, y) = self.in_page((x, y));
        let mut e = with_mods(e, mods)
            .with("composed", Member::Flag(true))
            .with("clientX", Member::Number(x))
            .with("clientY", Member::Number(y))
            // Where the window is on the screen is nobody's business.
            .with("screenX", Member::Number(x))
            .with("screenY", Member::Number(y))
            .with("buttons", Member::Number(f64::from(u8::from(pressed))));
        if e.interface == "PointerEvent" {
            e = e
                .with("pointerId", Member::Number(1.0))
                .with("pointerType", Member::Text("mouse".to_owned()))
                .with("isPrimary", Member::Flag(true));
        }
        e
    }

    /// See what the pointer is on, for the rules that ask (`:hover`, `:active`).
    /// Have the pictures come that waited until they are nearly in sight: no more than the
    /// height of the window away from it.
    pub(crate) fn fetch_what_is_near(&mut self) {
        if self.load.has_many_pictures() {
            self.loading(|l, cx| {
                l.drop_unused(cx.live);
                l.make_small(cx);
            });
        }
        let Some(laid) = self.live.laid.as_ref().filter(|l| !l.lazy.is_empty()) else {
            return;
        };
        let high = f64::from(self.live.view().1) / self.live.zoom();
        let near = |node: NodeId| {
            let at = self.live.stands_at(node);
            at.is_some_and(|(top, bottom)| top < high * 2.0 && bottom > -high)
        };
        let (now, later) = laid.lazy.iter().cloned().partition(|(node, _)| near(*node));
        let now: Vec<(NodeId, String)> = now;
        if let Some(laid) = self.live.laid.as_mut() {
            laid.lazy = later;
        }
        if !now.is_empty() {
            let keys = now.into_iter().map(|(_, key)| key).collect();
            self.loading(|l, cx| l.fetch_near(keys, cx));
        }
    }

    pub(crate) fn see_pointer(&mut self, kind: Pointer, point: P) {
        self.at = (kind != Pointer::Leave).then_some(point);
        let caught = self.acts.caught.filter(|n| self.is_in_page(*n));
        let over = caught.or_else(|| self.at.and_then(|at| self.under(at)));
        self.held = match kind {
            Pointer::Down => over,
            Pointer::Move => self.held,
            Pointer::Up | Pointer::Leave => None,
        };
        self.live.point(over, self.held);
    }

    /// The page has moved under the pointer, or been laid out anew.
    pub(crate) fn see_pointer_again(&mut self) {
        if let Some(at) = self.at {
            let over = self.under(at);
            self.live.point(over, self.held);
        }
    }

    /// Tell the page of the pointer. Returns whether it leaves what comes of it to us.
    pub(crate) fn tell_pointer(&mut self, kind: Pointer, point: P, mods: Mods) -> bool {
        if self.scripts.is_none() {
            return true;
        }
        let mut now = match kind {
            Pointer::Leave => None,
            _ => self.under(point),
        };
        let held = self.acts.down.is_some();
        if now.is_none() && held && kind != Pointer::Leave {
            // What is pressed in the page is moved and let go in it, wherever that is.
            now = self.live.root();
        }
        match kind {
            Pointer::Leave => {}
            Pointer::Down => {
                self.with_scripts(|h| h.held(now.is_some()));
            }
            _ => now = self.settle_capture(point, mods, held).or(now),
        }
        self.tell_over(now, point, mods);
        let what = match kind {
            Pointer::Move => "move",
            Pointer::Down => "down",
            Pointer::Up => "up",
            Pointer::Leave => {
                self.acts.told_at = None;
                return true;
            }
        };
        let pressed = kind == Pointer::Down || kind == Pointer::Move && self.acts.down.is_some();
        let mut times = 0;
        if kind == Pointer::Down {
            self.acts.down = now;
            let near = |a: P| (a.0 - point.0).abs() <= NEAR && (a.1 - point.1).abs() <= NEAR;
            times = match self.acts.last {
                Some((at, when, n)) if near(at) && when.elapsed() <= DOUBLE => n + 1,
                _ => 1,
            };
            self.acts.last = Some((point, Instant::now(), times));
        }
        if kind == Pointer::Down {
            let at = self.in_page(point);
            self.with_scripts(|h| h.touched(now, at));
        }
        let Some(node) = now else { return true };
        let mut left = true;
        for interface in ["PointerEvent", "MouseEvent"] {
            // A page that took a press as the pointer's hears nothing of it as a mouse's.
            if interface == "MouseEvent" && self.acts.muted {
                left = true;
                continue;
            }
            let name = if interface == "PointerEvent" {
                "pointer"
            } else {
                "mouse"
            };
            let e = Fired::of(interface, &format!("{name}{what}"));
            let mut e = self.mouse(e, point, mods, pressed);
            e = e.with("detail", Member::Number(f64::from(times)));
            if kind == Pointer::Move
                && let Some(was) = self.acts.told_at
            {
                let now = self.in_page(point);
                e = e
                    .with("movementX", Member::Number(now.0 - was.0))
                    .with("movementY", Member::Number(now.1 - was.1));
            }
            // Only the mouse event's answer counts.
            left = self.with_scripts(|h| h.fire(Target::Node(node), &e)) != Some(false);
            if kind == Pointer::Down && interface == "PointerEvent" {
                self.acts.muted = !left;
            }
        }
        if kind == Pointer::Up {
            self.acts.muted = false;
            self.acts.let_go_on = self.acts.caught;
            self.with_scripts(|h| h.held(false));
            self.settle_capture(point, mods, false);
        }
        self.acts.told_at = Some(self.in_page(point));
        left || kind != Pointer::Down
    }

    /// What the pointer did is something else from here on: the page hears no more of it as a
    /// pointer's (Pointer Events, "pointercancel").
    pub(crate) fn stop_pointer(&mut self, point: P, mods: Mods) {
        if let Some(node) = self.acts.over {
            let e = told("PointerEvent", "pointercancel");
            let e = self.mouse(e, point, mods, false);
            self.with_scripts(|h| h.fire(Target::Node(node), &e));
        }
        self.with_scripts(|h| h.held(false));
        self.settle_capture(point, mods, false);
        self.acts.down = None;
        self.acts.muted = false;
        self.acts.last = None;
        self.held = None;
        self.live.point(None, None);
    }

    /// What has the pointer to itself, after telling who got it or lost it.
    fn settle_capture(&mut self, point: P, mods: Mods, held: bool) -> Option<NodeId> {
        let like = Fired::of("PointerEvent", "");
        let like = self.mouse(like, point, mods, held);
        self.acts.caught = self.with_scripts(|h| h.captured(&like)).flatten();
        self.acts.caught
    }

    pub(crate) fn is_in_page(&self, node: NodeId) -> bool {
        let doc = self.live.doc.as_ref();
        doc.is_some_and(|d| d.arena.borrow().contains(node))
    }

    /// The pointer is over another element, or none.
    fn tell_over(&mut self, now: Option<NodeId>, point: P, mods: Mods) {
        let before = self.acts.over;
        if before == now {
            return;
        }
        self.acts.over = now;
        let chain = |n: Option<NodeId>| -> Vec<NodeId> {
            let (Some(n), Some(doc)) = (n, &self.live.doc) else {
                return Vec::new();
            };
            let arena = doc.arena.borrow();
            let all = std::iter::once(n).chain(arena.on_the_way(n));
            all.filter(|n| arena.get(*n).is_some_and(Node::is_element))
                .collect()
        };
        let (old, new) = (chain(before), chain(now));
        let gone: Vec<NodeId> = old.iter().filter(|n| !new.contains(n)).copied().collect();
        let come: Vec<NodeId> = new
            .iter()
            .rev()
            .filter(|n| !old.contains(n))
            .copied()
            .collect();
        let related = |n: Option<NodeId>| n.map_or(Member::Nothing, Member::Node);
        let pressed = self.acts.down.is_some();
        for (interface, name) in [("PointerEvent", "pointer"), ("MouseEvent", "mouse")] {
            let mut all: Vec<(NodeId, Fired)> = Vec::new();
            let bubbling = |what: &str| Fired::of(interface, &format!("{name}{what}"));
            let single = |what: &str| Fired {
                interface,
                ..Fired::plain(&format!("{name}{what}"))
            };
            all.extend(before.map(|n| (n, bubbling("out").with("relatedTarget", related(now)))));
            for n in &gone {
                all.push((*n, single("leave").with("relatedTarget", related(now))));
            }
            all.extend(now.map(|n| (n, bubbling("over").with("relatedTarget", related(before)))));
            for n in &come {
                all.push((*n, single("enter").with("relatedTarget", related(before))));
            }
            for (node, e) in all {
                let e = self.mouse(e, point, mods, pressed);
                self.with_scripts(|h| h.fire(Target::Node(node), &e));
            }
        }
    }

    /// The pointer was let go of: that is a click on whatever it was pressed and let go
    /// on.
    pub(crate) fn tell_click(&mut self, point: P, mods: Mods, dragged: bool) {
        let caught = self.acts.let_go_on.take();
        // Who selects the words of a link does not mean to go there. Others drag the link.
        let kept = dragged && caught.is_none() && self.link_under(point).is_some();
        let Some(down) = self.acts.down.take().filter(|_| !kept) else {
            return;
        };
        let up = caught.or_else(|| self.under(point));
        let on = up.and_then(|up| {
            let arena = self.live.doc.as_ref()?.arena.borrow();
            let around = |n: NodeId| std::iter::once(n).chain(arena.on_the_way(n));
            let mut over = around(up);
            over.find(|n| {
                around(down).any(|d| d == *n) && arena.get(*n).is_some_and(Node::is_element)
            })
        });
        let Some(node) = on else { return };
        let times = self.acts.last.map_or(1, |(_, _, n)| n);
        let event = |kind: &str| {
            let e = Fired::of("PointerEvent", kind);
            self.mouse(e, point, mods, false)
                .with("detail", Member::Number(f64::from(times)))
        };
        let (click, twice) = (event("click"), event("dblclick"));
        if let Some(Some(does)) = self.with_scripts(|h| h.click(node, &click)) {
            self.activate(does, Some(point));
        }
        if times == 2 {
            let twice = Fired {
                interface: "MouseEvent",
                ..twice
            };
            self.with_scripts(|h| h.fire(Target::Node(node), &twice));
        }
    }

    /// Another button was pressed and let go. The page is told, and what the button is for
    /// is done unless the page sees to it itself. With Shift the reader gets the menu
    /// whatever the page says.
    pub(crate) fn press_other(&mut self, which: Other, point: P, mods: Mods) {
        self.see_pointer(Pointer::Move, point);
        let now = self.under(point);
        self.tell_over(now, point, mods);
        let (number, held) = match which {
            Other::Middle => (1.0, 4.0),
            Other::Second => (2.0, 2.0),
        };
        let (mut goes, mut drifts) = (true, true);
        if let Some(node) = now {
            let mut tell = |interface: &'static str, kind: &str, held: f64| {
                let mut e = self.mouse(Fired::of(interface, kind), point, mods, false);
                e.members.retain(|m| m.0 != "buttons");
                let e = e
                    .with("button", Member::Number(number))
                    .with("buttons", Member::Number(held));
                self.with_scripts(|h| h.fire(Target::Node(node), &e)) != Some(false)
            };
            tell("PointerEvent", "pointerdown", held);
            drifts = tell("MouseEvent", "mousedown", held);
            tell("PointerEvent", "pointerup", 0.0);
            tell("MouseEvent", "mouseup", 0.0);
            goes = tell("PointerEvent", "auxclick", 0.0);
            if which == Other::Second {
                goes = tell("PointerEvent", "contextmenu", 0.0);
            }
        }
        match which {
            Other::Middle if goes => {
                if let Some(link) = self.link_under(point) {
                    self.follow(link);
                } else if drifts && self.can_drift(point) {
                    self.out.push(FromPage::Adrift { page: self.id });
                }
            }
            Other::Second if goes || mods.shift => {
                let what = self.beneath(now, point);
                self.out.push(FromPage::Menu {
                    page: self.id,
                    what: Box::new(what),
                });
            }
            _ => {}
        }
    }

    /// The reader asked for the menu with the keyboard: it is about what has that, and below
    /// it.
    pub(crate) fn menu_by_key(&mut self) {
        let px = crate::page::px_of;
        let caret = self.fill(|f, at| f.is_typing().then(|| f.caret_rect(at)).flatten());
        let caret = caret.flatten().map(|r| (r.x, r.y, r.height));
        let caret = caret.map(|(x, y, h)| (px(x), px(y), px(h)));
        let has = self.fill(|f, _| f.focus().map(|f| f.node)).flatten();
        let laid = self.live.laid.as_ref();
        let stop = laid.zip(has).and_then(|(laid, node)| {
            let (x, y, w, h) = laid.stop_at(node, &self.live.scroll, self.view())?;
            Some((x + (w / 2).min(8), y, h))
        });
        let place = caret.or_else(|| self.caret_on_screen()).or(stop);
        let (point, below) = match place {
            Some((x, y, h)) => ((x, y + h / 2), (x, y + h)),
            None => ((8, 8), (8, 8)),
        };
        if let Some(node) = self.keyed() {
            let e = Fired::of("PointerEvent", "contextmenu");
            let e = self.mouse(e, point, Mods::default(), false);
            let e = e.with("button", Member::Number(2.0));
            if self.with_scripts(|h| h.fire(Target::Node(node), &e)) == Some(false) {
                return;
            }
        }
        let what = match place {
            Some(_) => {
                let on = self.under(point);
                self.beneath(on, point)
            }
            // Nothing has the keyboard but the page.
            None => Beneath {
                chosen: self.selected_text().is_some(),
                ..Beneath::default()
            },
        };
        self.out.push(FromPage::MenuAt {
            page: self.id,
            at: below,
            what: Box::new(what),
        });
    }

    /// The link that a point is on.
    fn link_under(&self, point: P) -> Option<Link> {
        let laid = self.live.laid.as_ref()?;
        laid.link_at(point, &self.live.scroll, self.view()).cloned()
    }

    /// What a menu at this point can be about.
    fn beneath(&mut self, node: Option<NodeId>, point: P) -> Beneath {
        // The field there gets the keyboard, and keeps what is selected in it.
        let field = self.fill(|f, at| {
            let on = f.is_over_text(point, at).then(|| f.control_at(point, at));
            on.flatten().map(|n| f.focus().map(|f| f.node) == Some(n))
        });
        if field == Some(Some(false)) {
            self.fill_in(|f, at| f.press(point, Modifiers::NONE, at));
            self.fill_in(|f, at| f.release(point, at));
        }
        let edited = self.is_in_edited(point);
        let field = field.flatten().is_some() || edited;
        if !field && self.fill(|f, _| f.field().is_some()) == Some(true) {
            // What the menu does with text is then for the page.
            self.fill_in(|f, _| {
                f.give_focus(None, None);
                Did::Restyle
            });
        }
        let chosen_in_field = self.fill(|f, _| {
            let chosen = f.field().and_then(|c| f.chosen_text(c.node));
            chosen.is_some_and(|(a, b)| a != b)
        });
        let address = |href: String| UrlText::new(href).ok();
        let link = self.link_under(point);
        self.refers(link.as_ref().and_then(|l| l.refers));
        let link = link.map(|l| l.href).filter(|h| !crate::load::is_script(h));
        let picture = node.and_then(|n| self.live.picture_address(n));
        let picture = picture.filter(|p| p.starts_with("https:") || p.starts_with("http:"));
        Beneath {
            link: link.and_then(address),
            picture: picture.and_then(address),
            chosen: if field && !edited {
                chosen_in_field == Some(true)
            } else {
                self.selected_text().is_some()
            },
            field: field
                .then(|| self.fill(|f, _| f.is_typing()))
                .map(|w| w == Some(true) || edited),
        }
    }

    /// Tell the page of the wheel. Returns whether it leaves the scrolling to us.
    pub(crate) fn tell_wheel(&mut self, point: P, by: P, mods: Mods) -> bool {
        if self.scripts.is_none() {
            return true;
        }
        let Some(node) = self.under(point) else {
            return true;
        };
        let e = Fired::of("WheelEvent", "wheel");
        let e = self
            .mouse(e, point, mods, false)
            .with("deltaX", Member::Number(f64::from(by.0)))
            .with("deltaY", Member::Number(f64::from(by.1)));
        self.with_scripts(|h| h.fire(Target::Node(node), &e)) != Some(false)
    }

    /// What has the keyboard, for its events.
    fn keyed(&self) -> Option<NodeId> {
        let focus = self.live.filling.as_ref().and_then(|f| f.focus());
        let arena = self.live.doc.as_ref()?.arena.borrow();
        let focus = focus.map(|f| f.node).filter(|n| arena.contains(*n));
        focus.or_else(|| {
            let mut all = arena.descendants(arena.document());
            all.find(|n| arena.get(*n).is_some_and(|n| n.is_html("body")))
        })
    }

    /// Tell the page of what the reader pastes into a field. Returns whether it goes there.
    pub(crate) fn tell_paste(&mut self, text: &str) -> bool {
        let Some(node) = self.keyed() else {
            return true;
        };
        let e = Fired::of("ClipboardEvent", "paste")
            .with("clipboardData", Member::Pasted(text.to_owned()));
        self.with_scripts(|h| h.fire(Target::Node(node), &e)) != Some(false)
    }

    /// Tell the page of a key. Returns whether it leaves what that does to us.
    pub(crate) fn tell_key(&mut self, kind: &str, key: Key, mods: Mods, stroke: Stroke) -> bool {
        self.acts.quiet = false;
        let Some(node) = self.keyed().filter(|_| self.scripts.is_some()) else {
            return true;
        };
        let (name, code, number) = names_of(key, mods, stroke);
        // Of two that do the same, which one.
        let is_held = matches!(key, Key::Shift | Key::Control | Key::Alt | Key::Meta);
        let which = if code.starts_with("Numpad") {
            3.0
        } else if is_held {
            if code.ends_with("Right") { 2.0 } else { 1.0 }
        } else {
            0.0
        };
        let event = |kind: &str, char_code: u32| {
            with_mods(Fired::of("KeyboardEvent", kind), mods)
                .with("composed", Member::Flag(true))
                .with("repeat", Member::Flag(stroke.repeats))
                .with("location", Member::Number(which))
                .with("key", Member::Text(name.clone()))
                .with("code", Member::Text(code.clone()))
                .with("charCode", Member::Number(f64::from(char_code)))
                .with(
                    "keyCode",
                    Member::Number(f64::from(if char_code == 0 { number } else { char_code })),
                )
        };
        let e = event(kind, 0);
        let mut left = self.with_scripts(|h| h.fire(Target::Node(node), &e)) != Some(false);
        if kind == "keydown" {
            let types = match key {
                Key::Char(_) if !(mods.ctrl || mods.alt || mods.meta) => {
                    name.chars().next().map(u32::from)
                }
                Key::Enter => Some(13),
                _ => None,
            };
            if let Some(c) = types.filter(|_| left) {
                let e = event("keypress", c);
                left = self.with_scripts(|h| h.fire(Target::Node(node), &e)) != Some(false);
            }
            self.acts.quiet = !left;
        }
        left
    }
}
