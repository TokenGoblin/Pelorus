//! What a page says of what is in it to programs that use the window for the reader: a screen
//! reader, a voice that is told what to press (ADR 100).
//!
//! It is the accessibility tree (`px_a11y`) of what is laid out, with what is in its fields as
//! it is now and where everything is seen. Nobody hears it before somebody asked, and after the
//! first time only what is another since is said. What is typed in a password field is not.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use px_a11y::{A11yId, AccessibilityTree, BuildInputs, Politeness, Role};
use px_dom::NodeId;
use px_dom::form::{Forms, Kind as Control, TextKind};
use px_ipc::gpu::Bounded;
use px_ipc::heard::{Amount, Kind, MAX_GONE, MAX_THINGS, Marks, Thing, Tri, Use};
use px_ipc::page::{FromPage, Input, Key, LongText, Mods, ShortText, Stroke, WordText};
use px_ui::input::Modifiers;

use crate::page::Laid;
use crate::tell::{Style, is_whole, on_a_line};
use crate::view::View;

/// The least time from one time that it is said to the next.
const OFTEN: Duration = Duration::from_millis(200);
/// The most that is said in one message.
const MOST_BYTES: usize = 512 << 10;

/// What was said, for as long as somebody hears it.
#[derive(Debug)]
pub(crate) struct Hearing {
    said: HashMap<u64, Thing>,
    focus: u64,
    /// What had the keyboard when that was last seen to, whatever it says of what is in it.
    keys: u64,
    /// Nothing was said yet.
    begins: bool,
    /// Something may be another since.
    stale: bool,
    /// How often it had been laid out then.
    times: u64,
    next: Instant,
}

/// The key of an element or a text.
fn key_of(node: NodeId) -> u64 {
    node.to_opaque().get() as u64
}

fn node_of(key: u64) -> Option<NodeId> {
    let key = usize::try_from(key).ok()?;
    NodeId::from_opaque(std::num::NonZeroUsize::new(key)?)
}

/// What something is, as the window says it. Nothing for what only holds others.
fn kind_of(role: Role, level: Option<u32>, is_named: bool) -> Option<Kind> {
    Some(match role {
        Role::StaticText => Kind::Text,
        Role::Document => Kind::Document,
        Role::Dialog | Role::AlertDialog => Kind::Dialog,
        Role::Main => Kind::Main,
        Role::Navigation => Kind::Navigation,
        Role::Search => Kind::Search,
        Role::Form => Kind::Form,
        Role::Region
        | Role::Banner
        | Role::ContentInfo
        | Role::Complementary
        | Role::TabPanel
        | Role::Application => Kind::Region,
        Role::Heading => Kind::Heading(level.map_or(2, |l| l.clamp(1, 9) as u8)),
        Role::Img => Kind::Picture,
        Role::Link => Kind::Link,
        Role::Button => Kind::Button,
        Role::TextBox | Role::SearchBox => Kind::Field,
        Role::Checkbox | Role::Switch => Kind::Check,
        Role::Radio => Kind::Radio,
        Role::Combobox => Kind::Choice,
        Role::List | Role::Listbox | Role::Directory | Role::Feed => Kind::List,
        Role::ListItem | Role::Option => Kind::Item,
        Role::Table | Role::Grid | Role::TreeGrid => Kind::Table,
        Role::Row => Kind::Row,
        Role::Cell | Role::GridCell => Kind::Cell,
        Role::ColumnHeader | Role::RowHeader => Kind::Head,
        Role::TabList => Kind::Tabs,
        Role::Tab => Kind::Tab,
        Role::Toolbar => Kind::Bar,
        Role::Menu | Role::MenuBar => Kind::Menu,
        Role::MenuItem | Role::MenuItemCheckbox | Role::MenuItemRadio => Kind::MenuItem,
        Role::Slider => Kind::Slider,
        Role::SpinButton => Kind::Stepper,
        Role::ProgressBar | Role::Meter => Kind::Progress,
        Role::Tree => Kind::Tree,
        Role::TreeItem => Kind::TreeItem,
        Role::Separator => Kind::Line,
        Role::Alert | Role::Status | Role::Log | Role::Timer | Role::Marquee => Kind::Status,
        Role::Group | Role::RadioGroup | Role::Figure | Role::Article => Kind::Group,
        _ if is_named => Kind::Group,
        _ => return None,
    })
}

fn tri(t: px_a11y::Tri) -> Tri {
    match t {
        px_a11y::Tri::True => Tri::On,
        px_a11y::Tri::False => Tri::Off,
        px_a11y::Tri::Mixed => Tri::Partly,
    }
}

/// Whole thousandths, as far as there are any.
fn thousandths(v: f64) -> i64 {
    // It goes to the nearest there is.
    (v * 1000.0).round() as i64
}

fn long(text: &str) -> WordText {
    WordText::truncated(text.to_owned())
}

fn options_of(arena: &px_dom::Arena, select: NodeId) -> impl Iterator<Item = NodeId> {
    let is_option = |n: &NodeId| arena.get(*n).is_some_and(|n| n.is_html("option"));
    arena.descendants(select).filter(is_option)
}

/// The `<select>` that an option is of, and which of its options it is.
fn option_of(arena: &px_dom::Arena, node: NodeId) -> Option<(NodeId, usize)> {
    let is_select = |n: &NodeId| arena.get(*n).is_some_and(|n| n.is_html("select"));
    let select = arena.ancestors(node).into_iter().find(is_select)?;
    Some((select, options_of(arena, select).position(|n| n == node)?))
}

/// Reads the tree.
struct Reader<'a> {
    laid: &'a Laid,
    tree: AccessibilityTree,
    style: Style<'a>,
    forms: Option<&'a Forms>,
    /// The menu that is open.
    opened: Option<NodeId>,
    /// The field that is typed in, and what is chosen in it.
    typed: Option<(NodeId, [u32; 2])>,
    place: &'a dyn Fn(NodeId, bool) -> Option<[i32; 4]>,
}

impl Reader<'_> {
    /// What there is to say of a node, but for what it is in.
    fn one(&self, id: A11yId) -> Option<Thing> {
        let n = self.tree.node(id)?;
        let (role, dom) = (n.role(), n.dom_node());
        let is_text = role == Role::StaticText;
        let s = n.states();
        let p = n.props();
        let name = on_a_line(n.name());
        if is_text && name.is_empty() {
            return None;
        }
        // Something that a press does something to, though nothing else says so.
        let hand = !is_text && self.style.pressable(dom) == Some(dom);
        let is_named = !name.is_empty() || s.focusable;
        let mut kind = kind_of(role, p.level, is_named)?;
        if kind == Kind::Group && hand {
            kind = Kind::Button;
        }
        let live = match p.live.politeness {
            Politeness::Off => 0,
            Politeness::Polite => Marks::LIVE,
            Politeness::Assertive => Marks::LIVE | Marks::URGENT,
        };
        let presses = is_whole(role)
            && !matches!(role, Role::Img | Role::ProgressBar | Role::Meter)
            || role == Role::Combobox
            || hand;
        let when = |is: bool, mark: u32| if is { mark } else { 0 };
        let native = self.forms.is_some_and(|f| f.get(dom).is_some());
        // A slider that the page made itself takes keys, and no number.
        let made = p.range.is_some() && !native;
        let mut is = live
            | when(presses, Marks::PRESSED)
            | when(s.focusable, Marks::STOP)
            | when(s.disabled, Marks::OFF)
            | when(s.read_only || made, Marks::FIXED)
            | when(s.required, Marks::NEEDED)
            | when(s.invalid != px_a11y::Invalid::False, Marks::WRONG);
        let mut value = p.value.as_deref().map(long);
        let mut check = s.checked.or(s.pressed).map(tri);
        let control = self.forms.and_then(|f| f.get(dom));
        if let Some(c) = control {
            value = match c.kind {
                Control::Text(TextKind::Password) => {
                    is |= Marks::SECRET;
                    // How much there is can be seen on the screen as well.
                    Some(long(&"\u{2022}".repeat(c.value.chars().count().min(64))))
                }
                k if k.is_text() => Some(long(&c.value)),
                _ if !c.choices.is_empty() => {
                    let chosen = c.choices.iter().filter(|o| o.selected);
                    let all: Vec<String> = chosen.map(|o| on_a_line(&o.label)).collect();
                    Some(long(&all.join(", ")))
                }
                Control::Range | Control::File => Some(long(&c.says())),
                _ => value,
            };
            if s.checked.is_some() {
                check = Some(if c.checked { Tri::On } else { Tri::Off });
            }
        }
        let amount = p.range.and_then(|r| {
            let own = control.filter(|c| c.kind == Control::Range);
            let own = own.and_then(|c| c.value.parse::<f64>().ok());
            Some(Amount {
                now: thousandths(own.or(r.now)?),
                least: thousandths(r.min.unwrap_or(0.0)),
                most: thousandths(r.max.unwrap_or(100.0)),
            })
        });
        // A radio button is one of several and on, both.
        let chosen = s.selected.or(match (kind, check) {
            (Kind::Radio, Some(c)) => Some(c == Tri::On),
            _ => None,
        });
        Some(Thing {
            key: key_of(dom),
            parent: 0,
            at: 0,
            kind,
            name: long(&name),
            about: ShortText::truncated(on_a_line(n.description())),
            value,
            place: (self.place)(dom, is_text),
            check,
            open: match control.map(|c| c.kind) {
                Some(Control::Menu) => Some(self.opened == Some(dom)),
                _ => s.expanded,
            },
            chosen,
            amount,
            caret: self.typed.filter(|(n, _)| *n == dom).map(|(_, at)| at),
            is: Marks(is),
        })
    }

    /// The options of a `<select>`, which are shown by itself and not as what is in it.
    fn options(&self, select: NodeId) -> Vec<Thing> {
        let control = self.forms.and_then(|f| f.get(select));
        let choices = control.map_or(&[][..], |c| &c.choices);
        let nodes = options_of(&self.laid.kept.arena, select).take(choices.len());
        let of = |(at, (node, c)): (u32, (NodeId, &px_dom::form::Choice))| Thing {
            key: key_of(node),
            parent: key_of(select),
            at,
            kind: Kind::Item,
            name: long(&on_a_line(&c.label)),
            about: ShortText::truncated(c.group.clone().unwrap_or_default()),
            value: None,
            place: None,
            check: None,
            open: None,
            chosen: Some(c.selected),
            amount: None,
            caret: None,
            is: Marks(Marks::PRESSED | if c.disabled { Marks::OFF } else { 0 }),
        };
        (0u32..).zip(nodes.zip(choices)).map(of).collect()
    }

    /// All of it, what something is in before it.
    fn all(&self) -> Vec<Thing> {
        let mut out: Vec<Thing> = Vec::new();
        let mut count: HashMap<u64, u32> = HashMap::new();
        let mut rest: Vec<(A11yId, u64)> = self.tree.root().into_iter().map(|r| (r, 0)).collect();
        while let Some((id, parent)) = rest.pop() {
            let mut around = parent;
            if let Some(mut thing) = self.one(id) {
                // Only the document is in nothing.
                if parent == 0 && !out.is_empty() {
                    continue;
                }
                let at = count.entry(parent).or_default();
                (thing.parent, thing.at) = (parent, *at);
                *at += 1;
                around = thing.key;
                out.push(thing);
            }
            let node = self.tree.node(id);
            let options = node.map_or_else(Vec::new, |n| self.options(n.dom_node()));
            let whole = node.is_some_and(|n| is_whole(n.role())) || !options.is_empty();
            out.extend(options);
            if !whole {
                let children = self.tree.children(id).unwrap_or_default();
                rest.extend(children.into_iter().rev().map(|c| (c, around)));
            }
        }
        out
    }

    /// The one of what is in `node` that it says has the keyboard, if it says so.
    fn active_in(&self, node: NodeId) -> NodeId {
        let arena = &self.laid.kept.arena;
        let named = arena.attribute(node, "aria-activedescendant");
        let find = |id: &str| {
            let mut all = arena.descendants(arena.document());
            all.find(|n| arena.attribute(*n, "id") == Some(id))
        };
        named.and_then(find).unwrap_or(node)
    }
}

/// About how long it is as a message.
fn bytes_of(t: &Thing) -> usize {
    let value = t.value.as_ref().map_or(0, |v| v.as_str().len());
    96 + t.name.as_str().len() + t.about.as_str().len() + value
}

impl View {
    /// Somebody wants to hear what is in the page, or not any more.
    pub(crate) fn listen(&mut self, on: bool) {
        self.hearing = on.then(|| Hearing {
            said: HashMap::new(),
            focus: 0,
            keys: 0,
            begins: true,
            stale: true,
            times: 0,
            next: Instant::now(),
        });
    }

    /// It was seen to: say so if something may be another since. It was drawn anew, or not.
    pub(crate) fn may_be_another(&mut self, drawn: bool) {
        let focus = self.live.controls().and_then(|f| f.focus()).map(|f| f.node);
        let Some(h) = &mut self.hearing else { return };
        let focus = focus.map_or(0, key_of);
        h.stale |= drawn || h.times != self.live.times || focus != h.keys;
        (h.times, h.keys) = (self.live.times, focus);
    }

    /// When there is something to say, if there is.
    pub(crate) fn says_in(&self) -> Option<Duration> {
        let h = self.hearing.as_ref().filter(|h| h.stale)?;
        (self.live.ready && self.live.laid.is_some())
            .then(|| h.next.saturating_duration_since(Instant::now()))
    }

    /// Say what is another than it was, once it is time.
    pub(crate) fn say_what_there_is(&mut self) {
        if self.says_in().is_none_or(|d| !d.is_zero()) {
            return;
        }
        let begun = Instant::now();
        let Some((all, focus)) = self.what_there_is() else {
            return;
        };
        let page = self.id;
        let Some(h) = &mut self.hearing else { return };
        h.stale = false;
        let mut said = HashMap::with_capacity(all.len());
        let mut news = Vec::new();
        for t in all {
            if h.said.get(&t.key) != Some(&t) {
                news.push(t.clone());
            }
            said.insert(t.key, t);
        }
        let old = std::mem::replace(&mut h.said, said);
        let mut gone: Vec<u64> = old
            .into_keys()
            .filter(|k| !h.said.contains_key(k))
            .collect();
        gone.sort_unstable();
        let mut begins = std::mem::take(&mut h.begins);
        // One that takes long is not done all the time.
        h.next = begun + OFTEN.max(begun.elapsed() * 5);
        if news.is_empty() && gone.is_empty() && focus == h.focus && !begins {
            return;
        }
        h.focus = focus;
        let mut news = news.into_iter().peekable();
        let mut gone = gone.into_iter().peekable();
        loop {
            let mut some = Vec::new();
            let mut bytes = 0;
            while some.len() < MAX_THINGS
                && bytes < MOST_BYTES
                && let Some(t) = news.next()
            {
                bytes += bytes_of(&t);
                some.push(t);
            }
            let away = gone.by_ref().take(MAX_GONE).collect();
            let last = news.peek().is_none() && gone.peek().is_none();
            self.out.push(FromPage::Heard {
                page,
                begins: std::mem::take(&mut begins),
                things: Bounded::truncated(some),
                gone: Bounded::truncated(away),
                focus,
                last,
            });
            if last {
                return;
            }
        }
    }

    fn what_there_is(&mut self) -> Option<(Vec<Thing>, u64)> {
        let forms = self.live.controls().map(|f| f.forms().clone());
        let opened = self.live.controls().and_then(|f| f.opened());
        let focused = self.live.controls().and_then(|f| f.focus()).map(|f| f.node);
        let typed = self.live.controls().and_then(|f| f.typed_at());
        let (zoom, view) = (self.live.zoom(), self.view());
        let live = &self.live;
        let laid = live.laid.as_ref()?;
        let (texts, offsets) = (laid.text().texts(), laid.offsets(&live.scroll, view));
        let whole = |v: f64| (v * zoom).round() as i32;
        let place = |node: NodeId, is_text: bool| {
            if !is_text {
                let [x, y, w, h] = live.boxed(node)?.placed;
                let (left, top) = (whole(x), whole(y));
                return Some([left, top, whole(x + w) - left, whole(y + h) - top]);
            }
            let boxes = laid.text_boxes_at(texts.get(&node)?, &offsets);
            let mut boxes = boxes.into_iter().map(|r| {
                let px = |v: px_layout::geom::Au| v.to_nearest_px();
                [px(r.x), px(r.y), px(r.x + r.width), px(r.y + r.height)]
            });
            let first = boxes.next()?;
            let [l, t, r, b] = boxes.fold(first, |a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            });
            Some([l, t, r - l, b - t])
        };
        let style = Style {
            laid,
            hands: RefCell::default(),
        };
        let inputs = BuildInputs {
            style: Some(&style),
            bounds: None,
        };
        let reader = Reader {
            laid,
            tree: AccessibilityTree::build(&laid.kept.arena, inputs),
            style,
            forms: forms.as_ref(),
            opened,
            typed,
            place: &place,
        };
        let focus = focused.map_or(0, |n| key_of(reader.active_in(n)));
        Some((reader.all(), focus))
    }

    /// Have something in the page used, by the key that it was said with.
    pub(crate) fn used(&mut self, key: u64, how: Use) {
        use px_script::Stand::Nearest;
        self.ensure_layout();
        let said = self.hearing.as_ref().and_then(|h| h.said.get(&key));
        let Some(is) = said.map(|t| t.is) else { return };
        if is.has(Marks::OFF) {
            return;
        }
        let named = self.live.laid.as_ref().zip(node_of(key));
        let Some(node) = named.and_then(|(laid, n)| laid.live(n)) else {
            return;
        };
        match how {
            Use::Press => {
                let arena = &self.live.laid.as_ref().map(|l| &l.kept.arena);
                match arena.and_then(|a| option_of(a, node)) {
                    // It has no place of its own while the menu is closed.
                    Some((select, i)) => {
                        self.with_keyboard_on(select);
                        self.fill_in(|f, at| f.pick(select, i, at));
                    }
                    None => {
                        self.press_on(node);
                    }
                }
            }
            Use::Focus => {
                if is.has(Marks::STOP) {
                    self.with_keyboard_on(node);
                }
            }
            Use::Show => {
                self.scroll_with(|laid, at, view| laid.reveal_box(node, [Nearest; 2], at, view));
            }
            Use::Fill(words) => {
                if !is.has(Marks::FIXED) && self.with_keyboard_on(node) {
                    let mods = Modifiers::only(self.primary);
                    let mods = Mods {
                        ctrl: mods.ctrl,
                        meta: mods.meta,
                        ..Mods::default()
                    };
                    self.input(Input::Key(Key::Char('a'), mods, Stroke::default()));
                    if words.as_str().is_empty() {
                        self.input(Input::Key(Key::Delete, Mods::default(), Stroke::default()));
                    } else {
                        let words = LongText::truncated(words.as_str().to_owned());
                        self.input(Input::Text(words));
                    }
                }
            }
            Use::Amount(to) => {
                self.fill_in(|f, at| f.slide_to(node, to as f64 / 1000.0, at));
            }
        }
    }

    /// Give something the keyboard as a press on its label does. Whether it has it.
    fn with_keyboard_on(&mut self, node: NodeId) -> bool {
        let has = |v: &mut Self| {
            let focus = v.live.controls().and_then(|f| f.focus());
            focus.is_some_and(|f| f.node == node)
        };
        if !has(self) {
            self.fill_in(|f, _| f.focus_labelled(node));
            use px_script::Stand::Nearest;
            self.scroll_with(|laid, at, view| laid.reveal_box(node, [Nearest; 2], at, view));
        }
        has(self)
    }
}
