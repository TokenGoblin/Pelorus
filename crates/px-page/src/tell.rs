//! What a page says of itself to a program that the reader lets use it (ADR 078).
//!
//! It is the page as somebody hears it who cannot see it: the accessibility tree
//! (`px_a11y`) of what is laid out, with what is typed in its fields as it is now. What
//! can be used has a number before it, which is good until the next reading. What is
//! typed in a password field is not said, and neither is anything that is not shown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

use px_a11y::{A11yId, AccessibilityTree, BuildInputs, Role, StyleHints, StyleSource, Tri};
use px_dom::NodeId;
use px_dom::form::{Forms, Kind};
use px_ipc::page::{Chunk, FromPage, GuestAsk, Input, MAX_CHUNK_BYTES, Mods, Pointer};
use px_script::Outcome;

use crate::page::Laid;
use crate::view::View;

/// The most that is said of a page.
const MOST: usize = 2 << 20;
/// The most options of a menu that are said.
const OPTIONS: usize = 100;

/// How much text a page hides from such a reading before that is said.
const MUCH: usize = 80;
const VEILED: &str = "(More is shown than this. The page has marked it as not to be read now, \
     as pages do while a dialog is open.)";

/// Whether an element is displayed, as its style has it.
pub(crate) struct Style<'a> {
    pub(crate) laid: &'a Laid,
    /// Whether a press there does something, as far as the page says so with a hand.
    pub(crate) hands: RefCell<HashMap<NodeId, bool>>,
}

impl Style<'_> {
    fn shown(&self, node: NodeId) -> Option<px_css::script::Shown> {
        let kept = &self.laid.kept;
        let style = &self.laid.engine.style;
        style.shown(&kept.arena, &kept.root, node)
    }

    fn has_hand(&self, node: NodeId) -> bool {
        if let Some(known) = self.hands.borrow().get(&node) {
            return *known;
        }
        let hand = self.shown(node).is_some_and(|s| s.hand);
        self.hands.borrow_mut().insert(node, hand);
        hand
    }

    /// The outermost element around `node` that has the pointer be a hand.
    pub(crate) fn pressable(&self, node: NodeId) -> Option<NodeId> {
        let arena = &self.laid.kept.arena;
        let up = |n: &NodeId| arena.get(*n)?.parent();
        let around = std::iter::successors(Some(node), up);
        let elements = around.filter(|n| arena.get(*n).is_some_and(px_dom::Node::is_element));
        elements.take_while(|n| self.has_hand(*n)).last()
    }
}

impl StyleSource for Style<'_> {
    fn hints(&self, node: NodeId) -> Option<StyleHints> {
        let arena = &self.laid.kept.arena;
        arena.get(node).filter(|n| n.is_element())?;
        let shown = self.shown(node);
        Some(StyleHints {
            display_none: shown.is_some_and(|s| !s.displayed),
            visibility_hidden: shown.is_none_or(|s| !s.visible),
        })
    }
}

/// Those whose names say all there is in them.
pub(crate) fn is_whole(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Link
            | Role::Checkbox
            | Role::Radio
            | Role::Switch
            | Role::Option
            | Role::Tab
            | Role::MenuItem
            | Role::MenuItemCheckbox
            | Role::MenuItemRadio
            | Role::TreeItem
            | Role::Slider
            | Role::SpinButton
            | Role::ProgressBar
            | Role::Meter
            | Role::Img
            | Role::TextBox
            | Role::SearchBox
    )
}

/// On one line, whatever it is.
pub(crate) fn on_a_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Said<'a> {
    style: Style<'a>,
    tree: AccessibilityTree,
    forms: Option<&'a Forms>,
    text: String,
    /// The elements that have a number, from 1.
    numbers: Vec<NodeId>,
    /// The number of what can be pressed only by its hand, so that its texts share one.
    hands: HashMap<NodeId, usize>,
    /// Text goes on on the line that is there.
    open: Option<Option<A11yId>>,
    /// There was a space at the end of it.
    gap: bool,
}

impl Said<'_> {
    fn line(&mut self, deep: usize) {
        self.open = None;
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        for _ in 0..deep.min(20) {
            self.text.push(' ');
        }
    }

    fn number(&mut self, node: NodeId) -> usize {
        self.numbers.push(node);
        self.numbers.len()
    }

    /// A stretch of text, on the line of the one before it when they are in the same thing.
    fn words(&mut self, id: A11yId, dom: NodeId, name: &str, deep: usize) {
        let name = on_a_line(name);
        if name.is_empty() {
            return;
        }
        let hand = self.style.pressable(dom);
        if let Some(hand) = hand {
            self.line(deep);
            let n = match self.hands.get(&hand) {
                Some(n) => *n,
                None => {
                    let n = self.number(hand);
                    self.hands.insert(hand, n);
                    n
                }
            };
            let _ = write!(self.text, "[{n}] {name}");
            return;
        }
        let around = self.tree.parent(id);
        let arena = &self.style.laid.kept.arena;
        let raw = arena.get(dom).and_then(px_dom::Node::text);
        let raw = raw.map_or("", |t| &**t);
        let before = arena.get(dom).and_then(px_dom::Node::prev_sibling);
        let breaks = before
            .and_then(|b| arena.get(b))
            .is_some_and(|b| b.is_html("br"));
        let (begins, ends) = (
            raw.starts_with(char::is_whitespace),
            raw.ends_with(char::is_whitespace),
        );
        if self.open != Some(around) || breaks {
            self.line(deep);
            self.open = Some(around);
        } else if begins || self.gap {
            self.text.push(' ');
        }
        self.gap = ends;
        self.text.push_str(&name);
    }

    /// What a control holds, as it is now.
    fn held(&mut self, dom: NodeId, value: Option<&str>) {
        let control = self.forms.and_then(|f| f.get(dom));
        let Some(c) = control else {
            if let Some(v) = value.filter(|v| !v.is_empty()) {
                let _ = write!(self.text, " = \"{}\"", on_a_line(v));
            }
            return;
        };
        match c.kind {
            Kind::Text(px_dom::form::TextKind::Password) => {
                let holds = if c.value.is_empty() {
                    " (empty)"
                } else {
                    " (filled in, not said)"
                };
                self.text.push_str(holds);
            }
            k if k.is_text() => {
                let _ = write!(self.text, " = \"{}\"", on_a_line(&c.value));
                if c.value.is_empty() && !c.placeholder.is_empty() {
                    let _ = write!(self.text, " (hint: {})", on_a_line(&c.placeholder));
                }
            }
            _ if !c.choices.is_empty() => {
                let all: Vec<String> = c
                    .choices
                    .iter()
                    .take(OPTIONS)
                    .map(|o| {
                        let label = on_a_line(&o.label);
                        if o.selected {
                            format!("*{label}*")
                        } else {
                            label
                        }
                    })
                    .collect();
                let _ = write!(self.text, " of {}", all.join(" | "));
                if c.choices.len() > OPTIONS {
                    self.text.push_str(" | and more");
                }
            }
            Kind::Range | Kind::File => {
                let _ = write!(self.text, " = \"{}\"", on_a_line(&c.says()));
            }
            _ => {}
        }
    }

    fn one(&mut self, id: A11yId, deep: usize) -> bool {
        let Some(n) = self.tree.node(id).cloned() else {
            return false;
        };
        let (role, dom) = (n.role(), n.dom_node());
        if role == Role::StaticText {
            self.words(id, dom, n.name(), deep);
            return false;
        }
        let name = on_a_line(n.name());
        let whole = is_whole(role);
        let s = n.states();
        let usable = s.focusable || matches!(role, Role::Link if n.props().href.is_some());
        // One that only holds others can have the keyboard and still be nothing to press.
        if role == Role::Generic && name.is_empty() {
            return true;
        }
        let named = whole || usable || (!name.is_empty() && role != Role::Document);
        if !named && !matches!(role, Role::Heading | Role::ListItem | Role::Row) {
            return true;
        }
        if whole && name.is_empty() && !usable && role != Role::Img {
            return true;
        }
        self.line(deep);
        if usable || s.disabled {
            let number = self.number(dom);
            let _ = write!(self.text, "[{number}] ");
        }
        self.text.push_str(role.token());
        if let Some(level) = n.props().level.filter(|_| role == Role::Heading) {
            let _ = write!(self.text, " {level}");
        }
        // The words of a heading or a row follow; what is named by them is not said twice.
        let by_words = matches!(
            role,
            Role::Heading | Role::ListItem | Role::Row | Role::Cell
        );
        if (whole || !by_words) && !name.is_empty() {
            let _ = write!(self.text, ": {name}");
        }
        if let Some(href) = &n.props().href {
            let _ = write!(self.text, " <{}>", on_a_line(href));
        }
        self.held(dom, n.props().value.as_deref());
        let checked = self.forms.and_then(|f| f.get(dom)).map(|c| c.checked);
        let checked = s.checked.map(|was| match (checked, was) {
            (Some(true), _) | (None, Tri::True) => "checked",
            (Some(false), _) | (None, Tri::False) => "not checked",
            (None, Tri::Mixed) => "partly checked",
        });
        let pressed = s.pressed.map(|p| match p {
            Tri::True => "on",
            Tri::False => "off",
            Tri::Mixed => "partly on",
        });
        let open = s.expanded.map(|e| if e { "open" } else { "closed" });
        let marks = [
            checked,
            pressed,
            open,
            (s.selected == Some(true)).then_some("selected"),
            s.disabled.then_some("disabled"),
            s.required.then_some("required"),
        ];
        for mark in marks.into_iter().flatten() {
            let _ = write!(self.text, " ({mark})");
        }
        if matches!(role, Role::Heading | Role::ListItem | Role::Row) {
            self.text.push(':');
            self.open = Some(Some(id));
            self.gap = true;
        }
        // A menu says what there is in it already.
        !whole && self.forms.and_then(|f| f.get(dom)).is_none()
    }

    fn all(&mut self) {
        let mut rest: Vec<(A11yId, usize)> = self.tree.root().into_iter().map(|r| (r, 0)).collect();
        while let Some((id, deep)) = rest.pop() {
            if self.text.len() > MOST {
                self.line(0);
                self.text.push_str("(The page goes on.)");
                return;
            }
            let before = self.text.len();
            if self.one(id, deep) {
                let deeper = deep + usize::from(self.text.len() > before);
                let children = self.tree.children(id).unwrap_or_default();
                rest.extend(children.into_iter().rev().map(|c| (c, deeper)));
            }
        }
    }
}

/// Whether the page hides something from those who have it read to them that others see:
/// more than the odd sign or number that is said elsewhere.
fn veils(laid: &Laid, style: &Style<'_>) -> bool {
    let arena = &laid.kept.arena;
    let is_veil = |n: &NodeId| {
        let attrs = arena.get(*n).and_then(px_dom::Node::attrs);
        let mut attrs = attrs.unwrap_or_default().iter();
        attrs.any(|a| &*a.name.local == "aria-hidden" && &*a.value == "true")
    };
    let letters = |n: NodeId| {
        let texts = arena.descendants(n).filter_map(|d| arena.get(d)?.text());
        texts.map(|t| t.trim().len()).take(1000).sum::<usize>()
    };
    let veils = arena.descendants(arena.document()).filter(is_veil);
    let shown = |n: NodeId| {
        style
            .hints(n)
            .is_some_and(|h| !h.display_none && !h.visibility_hidden)
    };
    veils.take(1000).any(|n| letters(n) >= MUCH && shown(n))
}

/// The page in words, and the elements that have a number in them, from 1.
fn describe(laid: &Laid, forms: Option<&Forms>) -> (String, Vec<NodeId>) {
    let style = Style {
        laid,
        hands: RefCell::default(),
    };
    let inputs = BuildInputs {
        style: Some(&style),
        bounds: None,
    };
    let tree = AccessibilityTree::build(&laid.kept.arena, inputs);
    let mut said = Said {
        style,
        tree,
        forms,
        text: String::new(),
        numbers: Vec::new(),
        hands: HashMap::new(),
        open: None,
        gap: false,
    };
    said.all();
    if veils(laid, &said.style) {
        said.line(0);
        said.text.push_str(VEILED);
    }
    let live = said.numbers.iter().filter_map(|n| laid.live(*n)).collect();
    (said.text, live)
}

impl View {
    /// Do something for a program.
    pub(crate) fn guest(&mut self, ask: &GuestAsk) {
        let (fine, words) = match ask {
            GuestAsk::Read => {
                self.ensure_layout();
                let forms = self.live.controls().map(|f| f.forms().clone());
                let forms = forms.as_ref();
                let said = self.live.laid.as_ref().map(|laid| describe(laid, forms));
                match said {
                    Some((words, numbers)) => {
                        self.numbers = numbers;
                        (true, words)
                    }
                    None => (false, String::new()),
                }
            }
            GuestAsk::Press(n) => {
                let at = usize::try_from(*n).ok().and_then(|n| n.checked_sub(1));
                let node = at.and_then(|n| self.numbers.get(n).copied());
                (node.is_some_and(|n| self.press_on(n)), String::new())
            }
            GuestAsk::Run(code) => {
                let done = self.with_scripts(|h| h.eval(code.as_str()));
                match done {
                    Some(Outcome::Value(v)) => (true, v),
                    Some(Outcome::Error(e)) => (true, format!("It ended with an error: {e}")),
                    Some(Outcome::Terminated(_)) | None => (false, String::new()),
                }
            }
        };
        self.tell_guest(&words, fine);
    }

    fn tell_guest(&mut self, words: &str, fine: bool) {
        let page = self.id;
        let mut rest = words.as_bytes();
        loop {
            let (now, after) = rest.split_at(rest.len().min(MAX_CHUNK_BYTES));
            rest = after;
            self.out.push(FromPage::Told {
                page,
                bytes: Chunk::new(now.to_vec()).unwrap_or_default(),
                last: rest.is_empty(),
                fine,
            });
            if rest.is_empty() {
                return;
            }
        }
    }

    /// Press on an element as the reader would: have it in sight, and press where it is. One
    /// that something else is in front of is pressed all the same, as its label or a key
    /// would. Whether there was anything to press.
    pub(crate) fn press_on(&mut self, node: NodeId) -> bool {
        use px_script::Stand::Nearest;
        self.scroll_with(|laid, at, view| laid.reveal_box(node, [Nearest; 2], at, view));
        self.ensure_layout();
        let view = self.view();
        let zoom = self.live.zoom();
        let Some(boxed) = self.live.boxed(node) else {
            return false;
        };
        let [x, y, w, h] = boxed.placed;
        // The middle of what is in sight of it.
        let middle = |from: f64, long: f64, view: i32| {
            let (a, b) = (from * zoom, (from + long) * zoom);
            let m = (a.max(0.0) + b.min(f64::from(view))) / 2.0;
            format!("{m:.0}").parse::<i32>().unwrap_or(-1)
        };
        let point = (middle(x, w, view.0), middle(y, h, view.1));
        let Some(laid) = &self.live.laid else {
            return false;
        };
        let hit = laid.node_at(point, &self.live.scroll, view);
        let arena = &laid.kept.arena;
        let up = |n: &NodeId| arena.get(*n)?.parent();
        let is_its = std::iter::successors(hit, up).any(|n| n == node);
        if is_its {
            for kind in [Pointer::Move, Pointer::Down, Pointer::Up] {
                self.input(Input::Pointer(kind, point, Mods::default()));
            }
        } else {
            self.click_on(node);
            self.tell_of_changes();
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::page::{Resources, layout};

    fn read(source: &str) -> (String, usize) {
        let laid = layout(source, &Resources::default(), 800, 600).expect("a page");
        let (words, numbers) = describe(&laid, Some(&laid.forms));
        (words, numbers.len())
    }

    #[test]
    fn what_a_page_shows_and_hides_from_a_reading_is_said_to_be_there() {
        let much = "Words that are in sight. ".repeat(5);
        let hidden = |how: &str| {
            let page =
                format!("<div {how}><p>{much}</div><div role=dialog aria-label=Ask>Yes?</div>");
            read(&page).0
        };
        let said = hidden("aria-hidden=true");
        assert!(
            said.contains("Yes?") && !said.contains("in sight"),
            "{said}"
        );
        assert!(said.ends_with(VEILED), "{said}");
        for how in ["", "aria-hidden=true style='display: none'"] {
            assert!(!hidden(how).contains(VEILED));
        }
    }

    #[test]
    fn a_page_is_said_as_it_is_read() {
        let (words, n) = read(
            "<h1>Good <b>shoes</b></h1><p>They are <i>red</i>.<br>And new.</p>\
             <p style='display: none'>Not this.</p><p style='visibility: hidden'>Nor this.</p>\
             <a href='/more'>More <span>of them</span></a>\
             <ul><li>One<li>Two <button disabled>Buy</button></ul>\
             <img src=x alt='A shoe'>",
        );
        assert_eq!(
            words,
            "heading 1: Good shoes\nThey are red.\nAnd new.\n\
             [1] link: More of them </more>\nlistitem: One\nlistitem: Two\n \
             [2] button: Buy (disabled)\nimg: A shoe"
        );
        assert_eq!(n, 2);
    }

    #[test]
    fn fields_say_what_is_in_them_but_no_password() {
        let (words, _) = read(
            "<form><label>Name <input value='Ann'></label>\
             <input type=password value=secret aria-label=Key>\
             <input placeholder='Where to'>\
             <input type=checkbox checked aria-label=Fast>\
             <input type=checkbox aria-label=Slow>\
             <select aria-label=Size><option>S<option selected>M</select></form>",
        );
        assert!(!words.contains("secret"), "{words}");
        for has in [
            "textbox: Name = \"Ann\"",
            "Key (filled in, not said)",
            "= \"\" (hint: Where to)",
            "checkbox: Fast (checked)",
            "checkbox: Slow (not checked)",
            "Size of S | *M*",
        ] {
            assert!(words.contains(has), "{has} in {words}");
        }
    }

    #[test]
    fn what_a_hand_points_at_can_be_pressed() {
        let (words, n) = read(
            "<div style='cursor: pointer'><p>Red</p><p>shoes</p></div><p>Plain</p>\
             <a href=x>Link</a>",
        );
        assert!(
            words.contains("[1] Red\n") && words.contains("[1] shoes\n"),
            "{words}"
        );
        assert!(
            words.contains("\n Plain\n") || words.contains("\nPlain\n"),
            "{words}"
        );
        assert_eq!(n, 2);
    }
}
