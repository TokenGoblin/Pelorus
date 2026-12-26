//! HTML forms as data: what the controls of a document are, what is in them, and what
//! a form sends.
//!
//! [`Forms::read`] takes everything it needs out of the document once. After that the
//! arena is not needed: what the reader does (types, ticks, picks) changes a
//! [`Control`], and [`Forms::submission`] says what would go where. Nothing here draws
//! or fetches.
//!
//! The rules are HTML's, section 4.10: form owners (with the parser's form pointer, so
//! a form broken by a table still has its fields), disabledness through `fieldset`,
//! radio groups, the selectedness of a drop-down, value sanitization, constructing the
//! entry list, and the three encodings.
//!
//! # What it does not do
//!
//! A `pattern` is a script regular expression, which nothing here can read: whoever can
//! says so with [`Forms::check_patterns`]. `dirname`, form-associated custom elements and `<object>` send nothing.
//! Everything is sent as UTF-8, also on a page in another encoding.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::fold::Folds;
use crate::when;
use crate::{Arena, Node, NodeId, is_editing_host};

/// The most characters kept of one field's text.
pub const MAX_TEXT: usize = 1 << 20;

/// The most options of one list that are read.
pub const MAX_CHOICES: usize = 10_000;

/// The kinds of single-line text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Text,
    Search,
    Tel,
    Url,
    Email,
    Password,
    Number,
    /// Dates and times are typed in the form the value has ([`crate::when`]), or picked.
    Date,
    Month,
    Week,
    Time,
    DateTime,
    Color,
}

impl TextKind {
    /// Whether it is a date or a time.
    #[must_use]
    pub fn is_when(self) -> bool {
        when::steps(self).is_some()
    }

    /// Whether it is picked from a calendar, apart from being typed.
    #[must_use]
    pub fn has_calendar(self) -> bool {
        self.is_when() && self != Self::Time
    }

    /// Whether something to pick from hangs open from it: a calendar, or colours.
    #[must_use]
    pub fn has_panel(self) -> bool {
        self.has_calendar() || self == Self::Color
    }

    /// Whether a `pattern` is looked at.
    fn takes_pattern(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Search | Self::Tel | Self::Url | Self::Email | Self::Password
        )
    }
}

/// What a control is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A single line of text.
    Text(TextKind),
    /// `<textarea>`.
    Area {
        cols: u32,
        rows: u32,
    },
    Checkbox,
    Radio,
    /// `<select>` showing one option and a list to pick from.
    Menu,
    /// `<select>` showing several rows.
    List {
        rows: u32,
        multiple: bool,
    },
    Submit,
    Reset,
    /// Does nothing without a script.
    Button,
    /// A submit button that is a picture.
    Image,
    File,
    Range,
    Hidden,
    /// `<progress>` and `<meter>`: only shown. Nothing of a form's.
    Bar(Bar),
}

/// How full a `<progress>` or a `<meter>` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    /// In thousandths. `None` for work that does not say how far it has come.
    pub full: Option<u16>,
    pub tone: Tone,
}

/// What a meter's own bounds make of its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Of progress, which is neither good nor bad.
    Plain,
    Good,
    Fair,
    Poor,
}

impl Kind {
    /// Text is typed in it.
    #[must_use]
    pub fn is_text(self) -> bool {
        matches!(self, Kind::Text(_) | Kind::Area { .. })
    }

    /// It is a button of any sort.
    #[must_use]
    pub fn is_button(self) -> bool {
        matches!(
            self,
            Kind::Submit | Kind::Reset | Kind::Button | Kind::Image
        )
    }

    #[must_use]
    pub fn submits(self) -> bool {
        matches!(self, Kind::Submit | Kind::Image)
    }
}

/// One `<option>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub value: String,
    pub disabled: bool,
    /// The label of its `<optgroup>`.
    pub group: Option<String>,
    pub selected: bool,
    default: bool,
}

/// One row of a list of options as it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row<'a> {
    /// The label of a group, over its options.
    Group(&'a str),
    /// Option number so-and-so.
    Choice(usize, &'a Choice),
}

/// What a button's `form…` attributes say in place of the form's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Overrides {
    action: Option<String>,
    method: Option<String>,
    enctype: Option<String>,
    target: Option<String>,
    no_validate: bool,
}

/// One control, and what is in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub node: NodeId,
    pub kind: Kind,
    /// An `<input>`: if it is a button, its text is [`Control::label`] and not its content.
    pub is_input: bool,
    pub name: String,
    /// The form it belongs to.
    pub form: Option<NodeId>,
    /// The root of the shadow tree it is in, if it is in one.
    pub tree: Option<NodeId>,
    pub disabled: bool,
    pub read_only: bool,
    pub required: bool,
    pub placeholder: String,
    /// The page has given it one, which can be empty.
    pub has_placeholder: bool,
    /// The text of an `<input>` that is a button.
    pub label: String,
    /// `size`: how many characters wide a line of text is.
    pub size: u32,
    pub autofocus: bool,
    pub max_length: Option<usize>,
    /// What the text has to look like, and what the page says of that.
    pub pattern: Option<(String, String)>,
    min_length: Option<usize>,
    /// `min`, `max` and `step` as numbers, for the kinds that count.
    pub min: Option<f64>,
    pub max: Option<f64>,
    step: Option<f64>,
    tab_index: Option<i32>,
    over: Overrides,
    /// What is typed in it, or what it sends.
    pub value: String,
    pub checked: bool,
    pub choices: Vec<Choice>,
    /// What the `<datalist>` it names suggests for it. Fields share one list.
    pub hints: Arc<[Choice]>,
    /// The files picked for it, and whether there may be several.
    pub files: Vec<Picked>,
    pub many: bool,
    /// `accept`: which files it is for.
    pub accept: String,
    /// The reader has changed it.
    pub touched: bool,
    /// It holds what the reader or a script gave it, whatever its markup says now
    /// (HTML's "dirty" flags).
    pub given: bool,
    /// What script says is wrong with it (`setCustomValidity`); empty for nothing.
    pub wrong: String,
    first_value: String,
    first_checked: bool,
    /// Inside a `<datalist>`, which holds suggestions and sends nothing.
    aside: bool,
}

/// A file that the reader has picked for a page. What it holds is shared, not copied.
#[derive(Clone, PartialEq, Eq)]
pub struct Picked {
    /// Its name, without the folder it is in.
    pub name: String,
    /// Its media type, by its name; empty when nobody knows.
    pub kind: String,
    /// When it was changed, in milliseconds since 1970.
    pub modified_ms: i64,
    pub bytes: Arc<[u8]>,
}

impl core::fmt::Debug for Picked {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({} bytes)", self.name, self.bytes.len())
    }
}

/// One thing that a form sends under a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Text(String),
    /// A file, or nothing where none was picked.
    File(Option<Picked>),
}

/// What can be wrong with a control (HTML "validity states").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// It has to be filled in and is not.
    Missing,
    /// It is no address.
    Kind,
    Pattern,
    Long,
    Short,
    Under,
    Over,
    Step,
    /// What was typed is nothing of the kind it takes.
    Unread,
    /// Script says so.
    Said,
}

impl Control {
    /// Whether anybody checks what is in it (HTML "candidate for constraint validation").
    #[must_use]
    pub fn is_checked(&self) -> bool {
        let button = matches!(
            self.kind,
            Kind::Hidden | Kind::Button | Kind::Reset | Kind::Bar(_)
        );
        !(self.disabled || self.read_only || self.aside || button)
    }

    /// The option a menu shows.
    #[must_use]
    pub fn chosen(&self) -> Option<usize> {
        self.choices.iter().position(|c| c.selected)
    }

    /// Its options as rows, with the label of each group before its first.
    #[must_use]
    pub fn rows(&self) -> Vec<Row<'_>> {
        if self.kind.is_text() {
            let hints = self.hints.iter().enumerate();
            let fit = hints.filter(|(_, h)| self.fits(h));
            return fit.map(|(i, h)| Row::Choice(i, h)).collect();
        }
        let mut out = Vec::with_capacity(self.choices.len());
        let mut group: Option<&str> = None;
        for (i, c) in self.choices.iter().enumerate() {
            let own = c.group.as_deref();
            if own != group {
                group = own;
                out.extend(own.map(Row::Group));
            }
            out.push(Row::Choice(i, c));
        }
        out
    }

    /// Whether a suggestion goes with what is typed: that is somewhere in it, and not all
    /// of it already.
    fn fits(&self, hint: &Choice) -> bool {
        let typed = self.value.trim().to_lowercase();
        hint.value != self.value && hint.label.to_lowercase().contains(&typed)
    }

    /// How many options it has, or suggestions.
    #[must_use]
    pub fn options(&self) -> usize {
        if self.kind.is_text() {
            self.hints.len()
        } else {
            self.choices.len()
        }
    }

    /// The option `by` places from the one chosen that can be chosen: what the arrow
    /// keys go to.
    #[must_use]
    pub fn choice_from(&self, from: Option<usize>, by: i32) -> Option<usize> {
        let all = self.options();
        let ok = |i: &usize| {
            if self.kind.is_text() {
                self.hints.get(*i).is_some_and(|h| self.fits(h))
            } else {
                self.choices.get(*i).is_some_and(|c| !c.disabled)
            }
        };
        let steps = usize::try_from(by.unsigned_abs()).unwrap_or(1).max(1);
        let start = from.unwrap_or(usize::MAX);
        if by >= 0 {
            let first = from.map_or(0, |f| f + 1);
            let after: Vec<usize> = (first..all).filter(ok).take(steps).collect();
            after.last().copied().or(from)
        } else {
            let after: Vec<usize> = (0..start.min(all)).rev().filter(ok).take(steps).collect();
            after.last().copied().or(from)
        }
    }

    /// The next option after `from` whose label starts with `typed`, going round.
    #[must_use]
    pub fn choice_like(&self, from: Option<usize>, typed: &str) -> Option<usize> {
        let want = typed.to_lowercase();
        let n = self.choices.len();
        // Typing on may still mean the same one; a first letter means the next.
        let first = from.map_or(0, |f| if want.chars().count() > 1 { f } else { f + 1 });
        (0..n).map(|k| (first + k) % n).find(|i| {
            self.choices
                .get(*i)
                .is_some_and(|c| !c.disabled && c.label.to_lowercase().starts_with(&want))
        })
    }

    /// Nothing is typed in it, so its placeholder shows.
    #[must_use]
    pub fn shows_placeholder(&self) -> bool {
        self.kind.is_text() && self.value.is_empty() && !self.placeholder.is_empty()
    }

    /// The reader can type in it.
    #[must_use]
    pub fn is_writable(&self) -> bool {
        self.kind.is_text() && !self.disabled && !self.read_only
    }

    /// The value of a range as thousandths of the way along it.
    #[must_use]
    pub fn permille(&self) -> u32 {
        let (min, max) = self.span();
        let v = number(&self.value).unwrap_or(min);
        if max <= min {
            return 0;
        }
        (((v - min) / (max - min)).clamp(0.0, 1.0) * 1000.0).round() as u32
    }

    /// Put a range at a place along it, in thousandths, on the nearest step.
    pub fn slide_to(&mut self, permille: u32) {
        let (min, max) = self.span();
        let v = min + (max - min) * f64::from(permille.min(1000)) / 1000.0;
        self.set_number(v);
    }

    /// Put a number or a range at a value, on the nearest step that it can be at.
    pub fn slide_to_value(&mut self, value: f64) {
        if self.disabled || self.read_only || !value.is_finite() {
            return;
        }
        let (min, max) = self.span();
        self.set_number(value.clamp(min, max.max(min)));
    }

    /// Move a number or a range by so many steps.
    pub fn step_by(&mut self, steps: i32) {
        if self.disabled || self.read_only {
            return;
        }
        let (min, max) = self.span();
        let at =
            reads(self.kind, &self.value).unwrap_or(if self.min.is_some() { min } else { 0.0 });
        let step = self.step.unwrap_or(1.0);
        let v = at + step * f64::from(steps);
        // Up from below the least, or down from above the most, lands on it.
        self.set_number(v.clamp(min, max.max(min)));
    }

    fn halfway(&self) -> f64 {
        let (min, max) = self.span();
        min + (max - min) / 2.0
    }

    /// Put a number in it that nobody typed.
    fn settle(&mut self, v: f64) {
        let (min, max) = self.span();
        self.set_number(v.clamp(min, max));
        self.touched = false;
    }

    fn span(&self) -> (f64, f64) {
        if self.kind == Kind::Range {
            let min = self.min.unwrap_or(0.0);
            (min, self.max.unwrap_or(100.0).max(min))
        } else {
            (
                self.min.unwrap_or(f64::NEG_INFINITY),
                self.max.unwrap_or(f64::INFINITY),
            )
        }
    }

    /// What steps are counted from: the least, or what the page put in it.
    fn step_base(&self) -> f64 {
        self.min
            .or_else(|| reads(self.kind, &self.first_value))
            .unwrap_or_else(|| step_facts(self.kind).2)
    }

    fn set_number(&mut self, v: f64) {
        let (min, max) = self.span();
        let step = self.step.unwrap_or(1.0);
        let base = self.step_base();
        // Halfway goes up, also when binary puts it a hair below.
        let mut at = base + ((v - base) / step + 0.5 + 1e-9).floor() * step;
        if at > max {
            at -= step;
        }
        if at < min {
            at = min;
        }
        self.value = match self.kind {
            Kind::Text(k) if k.is_when() => match writes(self.kind, at) {
                Some(text) => text,
                None => return,
            },
            _ => show_number(at, step),
        };
        self.touched = true;
    }

    /// Whether a date or time, as [`when::read`] counts it, is one the page takes: within
    /// its bounds and on one of its steps.
    #[must_use]
    pub fn takes(&self, n: i64) -> bool {
        self.off_bounds(n as f64).is_none()
    }

    /// What is wrong with a number or a date as such.
    fn off_bounds(&self, v: f64) -> Option<Flaw> {
        let (under, over) = (
            self.min.is_some_and(|m| v < m),
            self.max.is_some_and(|m| v > m),
        );
        // A time from late to early goes over midnight.
        let around = self.kind == Kind::Text(TextKind::Time)
            && matches!((self.min, self.max), (Some(a), Some(b)) if a > b);
        if under && (over || !around) {
            return Some(Flaw::Under);
        }
        if over && !around {
            return Some(Flaw::Over);
        }
        let off = (v - self.step_base()) / self.step?;
        ((off - off.round()).abs() > 1e-6).then_some(Flaw::Step)
    }

    /// Put `text` in it, as typing or pasting would leave it.
    pub fn set_text(&mut self, text: &str) {
        self.value = match self.kind {
            Kind::Area { .. } => lines(text),
            _ => one_line(text),
        };
        self.touched = true;
    }

    fn reset(&mut self) {
        self.value.clone_from(&self.first_value);
        self.checked = self.first_checked;
        for c in &mut self.choices {
            c.selected = c.default;
        }
        settle(self.kind, &mut self.choices);
        self.touched = false;
        self.given = false;
        self.files.clear();
    }

    /// Hold these files, or the first of them.
    pub fn take_files(&mut self, mut files: Vec<Picked>) {
        if !self.many {
            files.truncate(1);
        }
        self.files = files;
        self.given = true;
    }

    /// What it says of itself: the text of a button, or what was picked.
    #[must_use]
    pub fn says(&self) -> String {
        match self.files.as_slice() {
            [] => self.label.clone(),
            [one] => one.name.clone(),
            all => format!("{} files", all.len()),
        }
    }

    /// Hold what it held before its document changed.
    fn carry(&mut self, old: &Control) {
        self.touched = old.touched;
        self.given = old.given;
        self.wrong.clone_from(&old.wrong);
        if !(old.given || old.touched)
            || core::mem::discriminant(&old.kind) != core::mem::discriminant(&self.kind)
        {
            return;
        }
        self.value.clone_from(&old.value);
        self.checked = old.checked;
        self.files.clone_from(&old.files);
    }
}

/// `v` without the noise of adding tenths in binary: no more decimals than the step has.
fn show_number(v: f64, step: f64) -> String {
    let text = format!("{step}");
    let decimals = text.split_once('.').map_or(0, |(_, d)| d.len()).min(12);
    let mut out = format!("{v:.decimals$}");
    if out.contains('.') {
        out.truncate(out.trim_end_matches('0').trim_end_matches('.').len());
    }
    if out == "-0" { "0".to_string() } else { out }
}

/// A form's own attributes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FormFacts {
    action: String,
    method: String,
    enctype: String,
    target: String,
    quiet: bool,
    no_validate: bool,
}

/// What clicking somewhere in the document is a click on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Touch {
    Control(NodeId),
    /// In a label, for this control.
    Label(NodeId),
}

/// The method a form is sent with, and what it sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Send {
    /// In the address: this is the new query.
    Get { query: String },
    /// In the body.
    Post { content_type: String, body: Vec<u8> },
}

/// Where a form goes and what it takes along.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    /// The `action`, as written; empty for the page's own address.
    pub action: String,
    pub send: Send,
    /// The `target`, as written.
    pub target: String,
    /// Nobody is to hear where it comes from (`rel=noreferrer`).
    pub quiet: bool,
}

/// How a control stands, for the selectors that ask (`:checked`, `:disabled`, …).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traits {
    /// `Some(true)` for `:disabled`, `Some(false)` for `:enabled`.
    pub disabled: Option<bool>,
    pub checked: bool,
    pub indeterminate: bool,
    /// `Some(true)` for `:required`, `Some(false)` for `:optional`.
    pub required: Option<bool>,
    pub writable: bool,
    pub placeholder_shown: bool,
    /// `:default`.
    pub default: bool,
    /// `Some(true)` for `:valid`, `Some(false)` for `:invalid`.
    pub valid: Option<bool>,
    /// The reader has changed it, so `:user-invalid` may say so.
    pub touched: bool,
}

/// The controls of a document. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Forms {
    /// In document order.
    controls: Vec<Control>,
    at: BTreeMap<NodeId, usize>,
    forms: BTreeMap<NodeId, FormFacts>,
    touch: BTreeMap<NodeId, Touch>,
    stops: Vec<NodeId>,
    /// Everything that can have the keyboard, in the order of the document.
    reached: Vec<NodeId>,
    /// What has it after a press on each node.
    near: BTreeMap<NodeId, NodeId>,
    /// The `<body>`, when all of the page is edited.
    whole: Option<NodeId>,
    disabled_sets: BTreeSet<NodeId>,
    sets: BTreeSet<NodeId>,
    options: BTreeMap<NodeId, (NodeId, usize)>,
    /// The bars of the document, which are drawn like controls and are none.
    bars: Vec<Control>,
    /// Elements with a meaning of a script's own that are for forms.
    own: Vec<crate::own::Part>,
    /// The sections of the document a reader can fold.
    pub folds: Folds,
    fits: Asked,
}

/// Whether all of a text (the second) is as a `pattern` says.
pub type Fits = fn(&str, &str) -> bool;

/// Who is asked about a `pattern`. Two documents are the same whoever that is.
#[derive(Clone, Copy, Debug, Default)]
struct Asked(Option<Fits>);

impl PartialEq for Asked {
    fn eq(&self, _: &Asked) -> bool {
        true
    }
}

fn attr<'a>(node: &'a Node, local: &str) -> Option<&'a str> {
    node.attrs()?
        .iter()
        .find(|a| a.name.ns.is_empty() && &*a.name.local == local)
        .map(|a| &*a.value)
}

/// The local name of an HTML element.
fn html(node: &Node) -> Option<&str> {
    let q = node.element_name()?;
    (q.ns == html5ever::ns!(html)).then_some(&*q.local)
}

fn text_of(arena: &Arena, id: NodeId) -> String {
    let mut out = String::new();
    let mut skip: Option<NodeId> = None;
    for n in arena.descendants(id) {
        if let Some(s) = skip {
            if arena.ancestors(n).any(|a| a == s) {
                continue;
            }
            skip = None;
        }
        let Some(node) = arena.get(n) else { continue };
        if html(node) == Some("script") {
            skip = Some(n);
        } else if let Some(t) = node.text() {
            out.push_str(t);
        }
    }
    out
}

fn collapse(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// HTML's "rules for parsing integers".
#[must_use]
pub fn integer(text: &str) -> Option<i32> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0c', '\r']);
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let signs = text.len() - digits.len();
    let end = digits.find(|c: char| !c.is_ascii_digit());
    text.get(..signs + end.unwrap_or(digits.len()))?
        .parse()
        .ok()
}

/// HTML's "rules for parsing non-negative integers", more than zero.
fn count(node: &Node, local: &str) -> Option<u32> {
    let v = attr(node, local)?.trim_start();
    let v = v.strip_prefix('+').unwrap_or(v);
    let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    v.get(..end)?.parse::<u32>().ok()
}

/// HTML's "valid floating-point number".
fn number(s: &str) -> Option<f64> {
    let rest = s.strip_prefix('-').unwrap_or(s);
    let first = rest.chars().next()?;
    if !(first.is_ascii_digit() || first == '.')
        || !rest
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+'))
    {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn lines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn one_line(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '\n' | '\r')).collect()
}

fn cap(mut s: String) -> String {
    if let Some((i, _)) = s.char_indices().nth(MAX_TEXT) {
        s.truncate(i);
    }
    s
}

/// The value sanitization algorithm of each kind, as far as it applies to a value the
/// page wrote.
#[must_use]
pub fn sanitize(kind: Kind, value: &str) -> String {
    match kind {
        Kind::Text(TextKind::Url | TextKind::Email) => one_line(value).trim().to_string(),
        Kind::Text(TextKind::Number) => {
            let v = value.trim();
            if number(v).is_some() {
                v.to_string()
            } else {
                String::new()
            }
        }
        Kind::Text(TextKind::Color) => {
            let hex = value.strip_prefix('#').unwrap_or("");
            if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                value.to_ascii_lowercase()
            } else {
                "#000000".to_string()
            }
        }
        Kind::Text(k) if k.is_when() => when::tidy(k, value).unwrap_or_default(),
        Kind::Text(_) => one_line(value),
        Kind::Area { .. } => lines(value),
        _ => value.to_string(),
    }
}

/// The value sanitization algorithm of a control, which for a range goes by what it may be.
#[must_use]
pub fn cleaned(arena: &Arena, id: NodeId, value: &str) -> String {
    let node = arena.get(id);
    let Some((node, kind)) = node.and_then(|n| Some((n, kind_of(n)?))) else {
        return value.to_string();
    };
    if kind != Kind::Range {
        return sanitize(kind, value);
    }
    let mut c = new_control(arena, id, node, "input", kind, &Above::default(), None);
    let half = c.halfway();
    c.settle(number(value.trim()).unwrap_or(half));
    c.value
}

/// What is wrong with a text field that is in no document, with this text in it, and what
/// to say of it. `None` for one that nobody checks, unless it is asked for `anyway`, and for
/// what is no text field.
#[must_use]
pub fn flaws_alone(
    arena: &Arena,
    id: NodeId,
    text: &str,
    fits: Fits,
    anyway: bool,
) -> Option<(Vec<Flaw>, String)> {
    let node = arena.get(id)?;
    let kind = kind_of(node)?;
    if !matches!(kind, Kind::Text(_) | Kind::Area { .. }) {
        return None;
    }
    let mut c = new_control(arena, id, node, html(node)?, kind, &Above::default(), None);
    if !(anyway || c.is_checked()) {
        return None;
    }
    c.value = cap(text.to_string());
    let alone = Forms {
        fits: Asked(Some(fits)),
        ..Forms::default()
    };
    let found = alone.own_complaint(&c);
    Some(found.map_or_else(Default::default, |(flaw, says)| (vec![flaw], says)))
}

/// The number that a control of this kind holds as text.
#[must_use]
pub fn reads(kind: Kind, value: &str) -> Option<f64> {
    match kind {
        Kind::Range | Kind::Text(TextKind::Number) => number(value.trim()),
        Kind::Text(k) => when::read(k, value.trim()).map(|n| n as f64),
        _ => None,
    }
}

/// The text of a number in a control of this kind. `None` when it holds no such number.
#[must_use]
pub fn writes(kind: Kind, n: f64) -> Option<String> {
    match kind {
        Kind::Range | Kind::Text(TextKind::Number) => Some(n.to_string()),
        Kind::Text(k) if n.is_finite() => when::write(k, n.floor() as i64),
        _ => None,
    }
}

/// What a step of 1 is for this kind, what it is when the page doesn't say, and what steps
/// are counted from (HTML "step scale factor", "default step", "default step base").
#[must_use]
pub fn step_facts(kind: Kind) -> (f64, f64, f64) {
    let of = match kind {
        Kind::Text(k) => when::steps(k),
        _ => None,
    };
    of.map_or((1.0, 1.0, 0.0), |(unit, step, base)| {
        (unit as f64, (unit * step) as f64, base as f64)
    })
}

/// How a date or time is typed, for a field that says nothing itself.
fn hint(kind: TextKind) -> &'static str {
    match kind {
        TextKind::Date => "yyyy-mm-dd",
        TextKind::Month => "yyyy-mm",
        TextKind::Week => "yyyy-Www",
        TextKind::Time => "hh:mm",
        TextKind::DateTime => "yyyy-mm-dd hh:mm",
        _ => "",
    }
}

/// The selectedness rules of a `<select>`: at most one option unless it is multiple,
/// and never none in a menu that has one to show.
fn settle(kind: Kind, choices: &mut [Choice]) {
    if matches!(kind, Kind::List { multiple: true, .. }) {
        return;
    }
    let last = choices.iter().rposition(|c| c.selected);
    let pick = last.or_else(|| {
        (kind == Kind::Menu)
            .then(|| choices.iter().position(|c| !c.disabled))
            .flatten()
    });
    for (i, c) in choices.iter_mut().enumerate() {
        c.selected = Some(i) == pick;
    }
}

fn thousandths(part: f64, whole: f64) -> u16 {
    if whole > 0.0 {
        ((part / whole).clamp(0.0, 1.0) * 1000.0).round() as u16
    } else {
        0
    }
}

fn progress(node: &Node) -> Bar {
    let num = |n: &str| attr(node, n).and_then(|v| number(v.trim()));
    let max = num("max").filter(|m| *m > 0.0).unwrap_or(1.0);
    Bar {
        full: attr(node, "value").map(|_| thousandths(num("value").unwrap_or(0.0), max)),
        tone: Tone::Plain,
    }
}

/// HTML's rules for the six numbers of a meter, each kept between those around it.
fn meter(node: &Node) -> Bar {
    let num = |n: &str| attr(node, n).and_then(|v| number(v.trim()));
    let min = num("min").unwrap_or(0.0);
    let max = num("max").unwrap_or(1.0).max(min);
    let value = num("value").unwrap_or(0.0).clamp(min, max);
    let low = num("low").unwrap_or(min).clamp(min, max);
    let high = num("high").unwrap_or(max).clamp(low, max);
    let best = num("optimum")
        .unwrap_or(min + (max - min) / 2.0)
        .clamp(min, max);
    // Which of the three stretches a number is in; then how far off the best one it is.
    let part = |v: f64| {
        if v < low {
            0i32
        } else if v <= high {
            1
        } else {
            2
        }
    };
    Bar {
        full: Some(thousandths(value - min, max - min)),
        tone: match (part(value) - part(best)).abs() {
            0 => Tone::Good,
            1 => Tone::Fair,
            _ => Tone::Poor,
        },
    }
}

fn input_kind(node: &Node) -> Kind {
    let t = attr(node, "type").unwrap_or("").to_ascii_lowercase();
    match t.as_str() {
        "hidden" => Kind::Hidden,
        "search" => Kind::Text(TextKind::Search),
        "tel" => Kind::Text(TextKind::Tel),
        "url" => Kind::Text(TextKind::Url),
        "email" => Kind::Text(TextKind::Email),
        "password" => Kind::Text(TextKind::Password),
        "number" => Kind::Text(TextKind::Number),
        "date" => Kind::Text(TextKind::Date),
        "month" => Kind::Text(TextKind::Month),
        "week" => Kind::Text(TextKind::Week),
        "time" => Kind::Text(TextKind::Time),
        "datetime-local" => Kind::Text(TextKind::DateTime),
        "color" => Kind::Text(TextKind::Color),
        "range" => Kind::Range,
        "checkbox" => Kind::Checkbox,
        "radio" => Kind::Radio,
        "file" => Kind::File,
        "submit" => Kind::Submit,
        "image" => Kind::Image,
        "reset" => Kind::Reset,
        "button" => Kind::Button,
        _ => Kind::Text(TextKind::Text),
    }
}

/// The kind of control an element is, if it is one.
#[must_use]
pub fn kind_of(node: &Node) -> Option<Kind> {
    Some(match html(node)? {
        "input" => input_kind(node),
        "textarea" => Kind::Area {
            cols: count(node, "cols")
                .filter(|n| *n > 0)
                .unwrap_or(20)
                .min(1000),
            rows: count(node, "rows")
                .filter(|n| *n > 0)
                .unwrap_or(2)
                .min(1000),
        },
        "select" => {
            let multiple = attr(node, "multiple").is_some();
            let size = count(node, "size")
                .filter(|n| *n > 0)
                .unwrap_or(if multiple { 4 } else { 1 });
            if multiple || size > 1 {
                Kind::List {
                    rows: size.min(100),
                    multiple,
                }
            } else {
                Kind::Menu
            }
        }
        "progress" => Kind::Bar(progress(node)),
        "meter" => Kind::Bar(meter(node)),
        "button" => match attr(node, "type")
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "reset" => Kind::Reset,
            "button" => Kind::Button,
            _ => Kind::Submit,
        },
        _ => return None,
    })
}

/// The walk of [`Forms::read`]: what is known of the ancestors of the current node.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Above {
    form: Option<NodeId>,
    label: Option<NodeId>,
    control: Option<NodeId>,
    select: Option<NodeId>,
    /// In a `<datalist>`.
    list: Option<NodeId>,
    disabled: bool,
    aside: bool,
    /// In a link or a button, which a click belongs to and not to a label outside it.
    taken: bool,
    /// In something that is there to be looked at only (`inert`).
    inert: bool,
    /// The nearest that can have the keyboard, itself included.
    near: Option<NodeId>,
}

impl Forms {
    /// The controls in `arena`.
    #[must_use]
    pub fn read(arena: &Arena) -> Forms {
        if !arena.has_shadows() {
            return Forms::read_flat(arena, arena);
        }
        let mut flat = arena.clone();
        flat.flatten();
        Forms::read_flat(&flat, arena)
    }

    /// Check the `pattern` of fields with this.
    pub fn check_patterns(&mut self, fits: Fits) {
        self.fits = Asked(Some(fits));
    }

    /// [`Self::read`], where the flat tree of the document is there already. What a control
    /// is in, as the reader sees it, is told by that tree, but which form and which label
    /// it has only by the tree of its own.
    #[must_use]
    pub fn read_flat(arena: &Arena, whole: &Arena) -> Forms {
        let mut out = Forms {
            folds: Folds::read(arena),
            own: whole.own_parts(),
            ..Forms::default()
        };
        let has_shadows = whole.has_shadows();
        let tree_of = |id: NodeId| has_shadows.then(|| whole.shadow_around(id)).flatten();
        let mut ids: BTreeMap<(Option<NodeId>, String), NodeId> = BTreeMap::new();
        // Those that nothing is known of, which are nearly all, are not in it.
        let mut above: BTreeMap<NodeId, Above> = BTreeMap::new();
        // Labels, with the `for` each has.
        let mut labels: Vec<(NodeId, Option<String>)> = Vec::new();
        let mut in_label: Vec<(NodeId, NodeId)> = Vec::new();
        let mut first_in_label: BTreeMap<NodeId, NodeId> = BTreeMap::new();
        let mut named_forms: Vec<(usize, String)> = Vec::new();
        let mut stops: Vec<(i32, NodeId)> = Vec::new();
        // What each `<datalist>` suggests, and the fields that name one.
        let mut lists: BTreeMap<NodeId, Vec<Choice>> = BTreeMap::new();
        let mut hinted: Vec<(usize, String)> = Vec::new();

        // What is in no slot is not shown, but it is there, and may be sent with a form.
        let unseen = |id: &NodeId| arena.is_in_page(*id);
        let unseen = has_shadows
            .then(|| whole.with_shadows(whole.document()))
            .into_iter()
            .flatten()
            .filter(|id| !unseen(id));
        for id in arena.descendants(arena.document()).chain(unseen) {
            let Some(node) = arena.get(id) else { continue };
            let is_under = |p: NodeId| above.get(&p).copied();
            let mut up = node.parent().and_then(is_under).unwrap_or_default();
            if has_shadows && let Some(own) = whole.get(id) {
                let own = own.parent().and_then(is_under).unwrap_or_default();
                (up.form, up.label) = (own.form, own.label);
                up.disabled = own.disabled;
            }
            let mut here = up;
            if let Some(control) = up.control {
                out.touch.insert(id, Touch::Control(control));
            } else if let Some(label) = up.label.filter(|_| !up.taken) {
                in_label.push((id, label));
            }
            let Some(name) = html(node) else {
                if let Some(near) = up.near {
                    out.near.insert(id, near);
                }
                if node.element_name().is_some() && here != Above::default() {
                    above.insert(id, here);
                }
                continue;
            };
            if let Some(i) = attr(node, "id").filter(|i| !i.is_empty()) {
                ids.entry((tree_of(id), i.to_string())).or_insert(id);
            }
            let tab_index = attr(node, "tabindex").and_then(integer);
            // What is edited in place has the keyboard as a whole.
            let edited = || attr(node, "contenteditable").is_some() && is_editing_host(arena, id);
            let tab_index = tab_index.or_else(|| edited().then_some(0));
            let kind = kind_of(node);
            here.inert |= attr(node, "inert").is_some();
            let had = stops.len();
            match name {
                "form" => {
                    here.form = Some(id);
                    let a = |n: &str| attr(node, n).unwrap_or("").to_string();
                    out.forms.insert(
                        id,
                        FormFacts {
                            action: a("action"),
                            method: a("method"),
                            enctype: a("enctype"),
                            target: a("target"),
                            quiet: a("rel")
                                .split_ascii_whitespace()
                                .any(|r| r.eq_ignore_ascii_case("noreferrer")),
                            no_validate: attr(node, "novalidate").is_some(),
                        },
                    );
                }
                "label" => {
                    here.label = Some(id);
                    labels.push((id, attr(node, "for").map(str::to_string)));
                    out.touch.remove(&id);
                    in_label.push((id, id));
                }
                "datalist" => {
                    here.aside = true;
                    here.list = Some(id);
                }
                "a" if attr(node, "href").is_some() => here.taken = true,
                "fieldset" => {
                    out.sets.insert(id);
                    if up.disabled || attr(node, "disabled").is_some() {
                        here.disabled = true;
                        out.disabled_sets.insert(id);
                    }
                }
                "legend" => {
                    // The first legend of a disabled fieldset is not disabled by it.
                    let set = node.parent();
                    let first = set.and_then(|s| {
                        arena
                            .child_ids(s)
                            .find(|c| arena.get(*c).and_then(html) == Some("legend"))
                    });
                    if first == Some(id)
                        && let Some(s) = set
                        && out.disabled_sets.contains(&s)
                    {
                        here.disabled = arena
                            .get(s)
                            .and_then(Node::parent)
                            .and_then(|p| above.get(&p))
                            .is_some_and(|a| a.disabled);
                    }
                }
                "option" => {
                    if let Some(select) = up.select {
                        out.read_option(arena, id, node, select);
                    }
                    if let Some(list) = up.list {
                        read_hint(arena, id, node, lists.entry(list).or_default());
                    }
                }
                _ => {}
            }
            if let Some(kind) = kind {
                if name == "button" {
                    here.control = Some(id);
                    here.taken = true;
                }
                if name == "select" {
                    here.select = Some(id);
                }
                let control = new_control(arena, id, node, name, kind, &up, tab_index);
                if matches!(kind, Kind::Bar(_)) {
                    out.bars.push(control);
                    if here != Above::default() {
                        above.insert(id, here);
                    }
                    continue;
                }
                if let Some(f) = attr(node, "form") {
                    named_forms.push((out.controls.len(), f.to_string()));
                }
                if let Some(list) = attr(node, "list").filter(|_| takes_hints(kind)) {
                    hinted.push((out.controls.len(), list.to_string()));
                }
                out.touch.insert(id, Touch::Control(id));
                if let Some(label) = up.label.filter(|_| kind != Kind::Hidden) {
                    first_in_label.entry(label).or_insert(id);
                }
                out.at.insert(id, out.controls.len());
                if !control.disabled && kind != Kind::Hidden {
                    here.near = Some(id);
                }
                let owner = up.form.or_else(|| whole.given_form(id));
                if !control.disabled && kind != Kind::Hidden && tab_index.unwrap_or(0) >= 0 {
                    stops.push((tab_index.unwrap_or(0), id));
                }
                out.controls.push(Control {
                    form: owner,
                    tree: tree_of(id),
                    ..control
                });
            } else if let Some(t) = tab_index {
                here.near = Some(id);
                if t >= 0 {
                    stops.push((t, id));
                }
            } else if node.is_frame() {
                // Tab goes on in the page that is in it.
                here.near = Some(id);
                stops.push((0, id));
            } else if matches!(name, "a" | "area") && attr(node, "href").is_some()
                || out.folds.is_summary(id)
            {
                here.near = Some(id);
                stops.push((0, id));
            }
            if here.inert {
                here.near = None;
                stops.truncate(had);
            }
            if let Some(near) = here.near {
                out.near.insert(id, near);
                if near == id {
                    out.reached.push(id);
                }
            }
            if here != Above::default() {
                above.insert(id, here);
            }
        }

        // A page that is edited as a whole is so below its last line too.
        let of = |n: NodeId, name: &str| {
            let is = |c: &NodeId| arena.get(*c).is_some_and(|c| c.is_html(name));
            arena.child_ids(n).find(is)
        };
        if let Some(root) = of(arena.document(), "html")
            && let Some(body) = of(root, "body")
            && crate::is_editing_host(arena, body)
            && out.near.get(&body) == Some(&body)
        {
            out.near.entry(root).or_insert(body);
            out.whole = Some(body);
        }

        for (i, form) in named_forms {
            if let Some(c) = out.controls.get_mut(i) {
                let form = ids.get(&(c.tree, form)).copied();
                c.form = form.filter(|f| out.forms.contains_key(f));
            }
        }
        let lists: BTreeMap<NodeId, Arc<[Choice]>> =
            lists.into_iter().map(|(n, l)| (n, l.into())).collect();
        for (i, list) in hinted {
            if let Some(c) = out.controls.get_mut(i)
                && let Some(l) = ids.get(&(c.tree, list)).and_then(|n| lists.get(n))
            {
                c.hints = Arc::clone(l);
            }
        }
        for c in &mut out.controls {
            settle(c.kind, &mut c.choices);
        }
        out.settle_radios();
        let mut goes: BTreeMap<NodeId, NodeId> = BTreeMap::new();
        for (label, wants) in labels {
            let to = match wants {
                Some(i) => ids
                    .get(&(tree_of(label), i))
                    .copied()
                    .filter(|n| out.get(*n).is_some_and(|c| c.kind != Kind::Hidden)),
                None => first_in_label.get(&label).copied(),
            };
            if let Some(to) = to {
                goes.insert(label, to);
            }
        }
        for (node, label) in in_label {
            if let Some(to) = goes.get(&label) {
                out.touch.entry(node).or_insert(Touch::Label(*to));
            }
        }
        // Those with a number first, in its order; then the rest as they come.
        stops.sort_by_key(|(t, _)| if *t > 0 { *t } else { i32::MAX });
        out.stops = stops.into_iter().map(|(_, id)| id).collect();
        out
    }

    /// Have the controls that `old` has too hold what they held there: the document has
    /// changed under the reader, not been read anew.
    pub fn carry(&mut self, old: &Forms) {
        for c in &mut self.controls {
            if let Some(was) = old.get(c.node) {
                c.carry(was);
            }
        }
        // An option is told by its element: others may have come before it.
        for (option, (select, i)) in &self.options {
            let was = old.options.get(option).and_then(|(select, i)| {
                let c = old.get(*select).filter(|c| c.given || c.touched)?;
                Some(c.choices.get(*i)?.selected)
            });
            let c = self.at.get(select).and_then(|i| self.controls.get_mut(*i));
            if let (Some(was), Some(c)) = (was, c)
                && let Some(o) = c.choices.get_mut(*i)
            {
                o.selected = was;
            }
        }
        for c in &mut self.controls {
            // A script can have a menu show none of its options (`selectedIndex = -1`), and
            // that stays so until there are others.
            let none = old.get(c.node).is_some_and(|was| {
                was.given
                    && was.choices.len() == c.choices.len()
                    && !was.choices.iter().any(|o| o.selected)
            });
            if !none {
                settle(c.kind, &mut c.choices);
            }
        }
        // A radio button that is on because its markup says so gave way to one that the
        // reader turned on, unless it is new.
        let mut new = Vec::new();
        for c in self.controls.iter_mut().filter(|c| c.kind == Kind::Radio) {
            match old.get(c.node) {
                Some(was) => c.checked &= was.checked || c.given || c.touched,
                None if c.checked => new.push(c.node),
                None => {}
            }
        }
        for node in new {
            self.switch_on(node);
        }
    }

    fn read_option(&mut self, arena: &Arena, id: NodeId, node: &Node, select: NodeId) {
        let Some(c) = self
            .at
            .get(&select)
            .and_then(|i| self.controls.get_mut(*i))
            .filter(|c| c.choices.len() < MAX_CHOICES)
        else {
            return;
        };
        let group = node
            .parent()
            .and_then(|p| arena.get(p))
            .filter(|p| html(p) == Some("optgroup"));
        let text = collapse(&text_of(arena, id));
        let label = attr(node, "label").filter(|l| !l.is_empty());
        self.options.insert(id, (select, c.choices.len()));
        let selected = attr(node, "selected").is_some();
        c.choices.push(Choice {
            label: label.map_or_else(|| text.clone(), str::to_string),
            value: attr(node, "value").map_or(text, str::to_string),
            disabled: attr(node, "disabled").is_some()
                || group.is_some_and(|g| attr(g, "disabled").is_some()),
            group: group.map(|g| attr(g, "label").unwrap_or("").to_string()),
            selected,
            default: selected,
        });
    }

    /// In document order.
    #[must_use]
    pub fn controls(&self) -> &[Control] {
        &self.controls
    }

    /// Everything that is drawn as a control: the controls, and the bars.
    pub fn drawn(&self) -> impl Iterator<Item = &Control> {
        self.controls.iter().chain(&self.bars)
    }

    /// What of [`Self::drawn`] is at `node`.
    #[must_use]
    pub fn drawn_at(&self, node: NodeId) -> Option<&Control> {
        self.get(node)
            .or_else(|| self.bars.iter().find(|b| b.node == node))
    }

    #[must_use]
    pub fn get(&self, node: NodeId) -> Option<&Control> {
        self.controls.get(*self.at.get(&node)?)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut Control> {
        self.controls.get_mut(*self.at.get(&node)?)
    }

    /// Everything Tab can ever stop at, in order: every button of a radio group too.
    #[must_use]
    pub fn all_stops(&self) -> &[NodeId] {
        &self.stops
    }

    /// Whether something can have the keyboard, if only when a script or a press gives it.
    #[must_use]
    pub fn takes_focus(&self, node: NodeId) -> bool {
        self.near.get(&node) == Some(&node)
    }

    /// What has the keyboard after a press on `node`: the nearest that can.
    #[must_use]
    pub fn focus_near(&self, node: NodeId) -> Option<NodeId> {
        self.near.get(&node).copied()
    }

    /// What has the keyboard after a press where nothing is.
    #[must_use]
    pub fn focus_beside_all(&self) -> Option<NodeId> {
        self.whole
    }

    /// Those of `stops` that come before and after something Tab does not stop at, but that
    /// can have the keyboard.
    #[must_use]
    pub fn stops_around(&self, node: NodeId, stops: &[NodeId]) -> (Option<NodeId>, Option<NodeId>) {
        let mut before = None;
        let mut all = self.reached.iter();
        for n in all.by_ref().take_while(|n| **n != node) {
            if stops.contains(n) {
                before = Some(*n);
            }
        }
        (before, all.find(|n| stops.contains(n)).copied())
    }

    /// What Tab goes through, in order. Some of it may not be rendered.
    #[must_use]
    pub fn stops(&self) -> Vec<NodeId> {
        let keep = |id: &NodeId| {
            let Some(c) = self.get(*id).filter(|c| c.kind == Kind::Radio) else {
                return true;
            };
            // A radio group is one stop: the one that is on, or the first.
            let group = self.group_of(c.node);
            let on = group
                .iter()
                .find(|n| self.get(**n).is_some_and(|c| c.checked && !c.disabled));
            on.or_else(|| {
                group
                    .iter()
                    .find(|n| self.get(**n).is_some_and(|c| !c.disabled))
            })
            .is_none_or(|n| *n == c.node)
        };
        self.stops.iter().copied().filter(keep).collect()
    }

    /// The control a click on `node` is for: the one it is in, or the one whose label
    /// it is in.
    #[must_use]
    pub fn touched_by(&self, node: NodeId) -> Option<NodeId> {
        match self.touch.get(&node)? {
            Touch::Control(c) | Touch::Label(c) => Some(*c),
        }
    }

    /// The control `node` is part of.
    #[must_use]
    pub fn control_of(&self, node: NodeId) -> Option<NodeId> {
        match self.touch.get(&node)? {
            Touch::Control(c) => Some(*c),
            Touch::Label(_) => None,
        }
    }

    /// The radio buttons that share a group with `node`, itself included.
    #[must_use]
    pub fn group_of(&self, node: NodeId) -> Vec<NodeId> {
        let Some(me) = self.get(node) else {
            return Vec::new();
        };
        if me.name.is_empty() {
            return vec![node];
        }
        let of = |c: &Control| (c.form, c.tree);
        self.controls
            .iter()
            .filter(|c| c.kind == Kind::Radio && c.name == me.name && of(c) == of(me))
            .map(|c| c.node)
            .collect()
    }

    /// Of the radio buttons on in one group, only the last stays on.
    fn settle_radios(&mut self) {
        let on: Vec<NodeId> = self
            .controls
            .iter()
            .filter(|c| c.kind == Kind::Radio && c.checked)
            .map(|c| c.node)
            .collect();
        for node in on {
            self.switch_on(node);
        }
        for c in &mut self.controls {
            if c.kind == Kind::Radio && !c.touched {
                c.first_checked = c.checked;
            }
        }
    }

    /// Turn a radio button on and the rest of its group off, or a checkbox on.
    pub fn switch_on(&mut self, node: NodeId) {
        let is_radio = self.get(node).is_some_and(|c| c.kind == Kind::Radio);
        let group = match is_radio {
            true => self.group_of(node),
            false => vec![node],
        };
        for n in group {
            if let Some(c) = self.get_mut(n) {
                c.checked = n == node;
            }
        }
    }

    /// What pressing a checkbox or a radio button does. Whether it did anything.
    pub fn toggle(&mut self, node: NodeId) -> bool {
        let Some(c) = self.get_mut(node).filter(|c| !c.disabled) else {
            return false;
        };
        match c.kind {
            Kind::Checkbox => {
                c.checked = !c.checked;
                c.touched = true;
                true
            }
            Kind::Radio if !c.checked => {
                c.touched = true;
                self.switch_on(node);
                true
            }
            _ => false,
        }
    }

    /// Choose option `i` of a `<select>`. With `add`, and when it takes several, turn
    /// that one alone on or off.
    pub fn choose(&mut self, node: NodeId, i: usize, add: bool) -> bool {
        let Some(c) = self.get_mut(node).filter(|c| !c.disabled) else {
            return false;
        };
        if c.choices.get(i).is_none_or(|o| o.disabled) {
            return false;
        }
        let add = add && matches!(c.kind, Kind::List { multiple: true, .. });
        let before: Vec<bool> = c.choices.iter().map(|o| o.selected).collect();
        for (n, o) in c.choices.iter_mut().enumerate() {
            if n == i {
                o.selected = !add || !o.selected;
            } else if !add {
                o.selected = false;
            }
        }
        c.touched = true;
        !c.choices.iter().map(|o| o.selected).eq(before)
    }

    /// Put every control of a form back as the page made it.
    pub fn reset(&mut self, form: NodeId) {
        for c in &mut self.controls {
            if c.form == Some(form) {
                c.reset();
            }
        }
        self.settle_radios();
    }

    /// The button that pressing Enter in a field presses.
    #[must_use]
    pub fn default_button(&self, form: NodeId) -> Option<&Control> {
        self.controls
            .iter()
            .find(|c| c.form == Some(form) && c.kind.submits())
    }

    /// What Enter in field `node` does (HTML "implicit submission"): press the button
    /// returned, or send the form without one.
    #[must_use]
    pub fn on_enter(&self, node: NodeId) -> Option<Option<NodeId>> {
        let form = self.get(node)?.form?;
        if let Some(b) = self.default_button(form) {
            return (!b.disabled).then_some(Some(b.node));
        }
        let fields = self
            .controls
            .iter()
            .filter(|c| c.form == Some(form) && matches!(c.kind, Kind::Text(_)));
        (fields.count() <= 1).then_some(None)
    }

    /// Why a control will not do as it is (HTML "constraint validation").
    fn complaint(&self, c: &Control) -> Option<(Flaw, String)> {
        if !c.is_checked() {
            return None;
        }
        if !c.wrong.is_empty() {
            return Some((Flaw::Said, c.wrong.clone()));
        }
        self.own_complaint(c)
    }

    /// What is wrong with it but for what the page says.
    fn own_complaint(&self, c: &Control) -> Option<(Flaw, String)> {
        let missing = |s: &str| Some((Flaw::Missing, s.to_string()));
        match c.kind {
            Kind::Checkbox if c.required && !c.checked => {
                return missing("Tick this box to go on.");
            }
            Kind::Radio => {
                let group = self.group_of(c.node);
                let of = |f: &dyn Fn(&Control) -> bool| {
                    group.iter().any(|n| self.get(*n).is_some_and(f))
                };
                if of(&|c| c.required) && !of(&|c| c.checked) {
                    return missing("Pick one of these.");
                }
                return None;
            }
            Kind::Menu | Kind::List { .. } => {
                let empty = !c.choices.iter().enumerate().any(|(i, o)| {
                    // The empty first option of a menu is a prompt, not an answer.
                    let prompt =
                        i == 0 && c.kind == Kind::Menu && o.value.is_empty() && o.group.is_none();
                    o.selected && !prompt
                });
                return if c.required && empty {
                    missing("Pick something from this list.")
                } else {
                    None
                };
            }
            Kind::File if c.required && c.files.is_empty() => {
                return missing("Choose a file.");
            }
            Kind::Text(_) | Kind::Area { .. } => {}
            _ => return None,
        }
        if c.value.is_empty() {
            return if c.required {
                missing("Fill this in.")
            } else {
                None
            };
        }
        let long = c.value.encode_utf16().count();
        if let Some(least) = c.min_length.filter(|m| c.touched && long < *m) {
            let says = format!("This needs at least {least} characters. It has {long}.");
            return Some((Flaw::Short, says));
        }
        let is = |flaw: Flaw, says: String| Some((flaw, says));
        let fits = |(p, _): &&(String, String)| self.fits.0.is_none_or(|f| f(p, &c.value));
        let odd = c.pattern.as_ref().filter(|p| !fits(p));
        let own = match c.kind {
            Kind::Text(TextKind::Email) if !is_email(c.value.trim()) => {
                let says = "This is not an email address, such as name@example.com.";
                is(Flaw::Kind, says.to_string())
            }
            Kind::Text(TextKind::Url) if !is_url(c.value.trim()) => {
                let says = "This is not a web address, such as https://example.com.";
                is(Flaw::Kind, says.to_string())
            }
            Kind::Text(TextKind::Number) => match number(c.value.trim()) {
                None => is(Flaw::Unread, "This is not a number.".to_string()),
                Some(v) => c.off_bounds(v).map(|flaw| {
                    let says = match flaw {
                        Flaw::Under => {
                            format!("This has to be {} or more.", c.min.unwrap_or_default())
                        }
                        Flaw::Over => {
                            format!("This has to be {} or less.", c.max.unwrap_or_default())
                        }
                        _ => format!("This goes up in steps of {}.", c.step.unwrap_or(1.0)),
                    };
                    (flaw, says)
                }),
            },
            Kind::Text(k) if k.is_when() => match when::read(k, c.value.trim()) {
                None => is(Flaw::Unread, format!("Write this as {}.", hint(k))),
                Some(v) => c.off_bounds(v as f64).map(|flaw| {
                    let bound = |b: Option<f64>| b.and_then(|b| writes(c.kind, b));
                    let says = match (flaw, bound(c.min), bound(c.max)) {
                        (Flaw::Under, Some(from), _) => {
                            format!("This has to be {from} or later.")
                        }
                        (Flaw::Over, _, Some(to)) => format!("This has to be {to} or earlier."),
                        _ => "This page doesn't take that one. Pick another.".to_string(),
                    };
                    (flaw, says)
                }),
            },
            _ => None,
        };
        own.or_else(|| {
            let says = match odd?.1.trim() {
                "" => "This is not written the way this page asks for.".to_string(),
                title => format!("This page asks for: {title}"),
            };
            Some((Flaw::Pattern, says))
        })
    }

    /// What is wrong with a control as script sees it: everything, and what to say of it
    /// first. `None` when it is no control or nobody checks it.
    #[must_use]
    pub fn flaws(&self, node: NodeId) -> Option<(Vec<Flaw>, String)> {
        let own = self.own.iter().any(|o| o.node == node);
        if !own && !self.get(node)?.is_checked() {
            return None;
        }
        self.flaws_anyway(node)
    }

    /// The same, also of one that nobody checks, like one that is disabled.
    #[must_use]
    pub fn flaws_anyway(&self, node: NodeId) -> Option<(Vec<Flaw>, String)> {
        if let Some(own) = self.own.iter().find(|o| o.node == node) {
            return own.flaws.clone();
        }
        let c = self.get(node)?;
        let own = self.own_complaint(c);
        let said = (!c.wrong.is_empty()).then(|| (Flaw::Said, c.wrong.clone()));
        let all: Vec<(Flaw, String)> = said.into_iter().chain(own).collect();
        let first = all.first().map(|f| f.1.clone()).unwrap_or_default();
        Some((all.into_iter().map(|f| f.0).collect(), first))
    }

    /// The controls that keep a form from being sent by `button`, in order.
    #[must_use]
    pub fn unready(&self, form: NodeId, button: Option<NodeId>) -> Vec<NodeId> {
        let over = button.and_then(|b| self.get(b));
        let free = |f: &FormFacts| f.no_validate || over.is_some_and(|b| b.over.no_validate);
        if self.forms.get(&form).is_none_or(free) {
            return Vec::new();
        }
        let all = self.controls.iter();
        let own = self.own.iter().filter(|o| o.form == Some(form));
        let own = own.filter(|o| o.flaws.as_ref().is_some_and(|f| !f.0.is_empty()));
        all.filter(|c| c.form == Some(form) && self.complaint(c).is_some())
            .map(|c| c.node)
            .chain(own.map(|o| o.node))
            .collect()
    }

    /// How the selectors see an element. `None` for one they have nothing to ask about.
    #[must_use]
    pub fn traits(&self, node: NodeId) -> Option<Traits> {
        if self.sets.contains(&node) {
            return Some(Traits {
                disabled: Some(self.disabled_sets.contains(&node)),
                ..Traits::default()
            });
        }
        if let Some((select, i)) = self.options.get(&node) {
            let o = self.get(*select)?.choices.get(*i)?;
            return Some(Traits {
                disabled: Some(o.disabled),
                checked: o.selected,
                default: o.default,
                ..Traits::default()
            });
        }
        if let Some(own) = self.own.iter().find(|o| o.node == node) {
            return Some(Traits {
                valid: own.flaws.as_ref().map(|f| f.0.is_empty()),
                ..Traits::default()
            });
        }
        let c = self.get(node)?;
        let checks = !c.kind.is_button() && !matches!(c.kind, Kind::Hidden | Kind::Range);
        let first_button = c.kind.submits()
            && c.form
                .and_then(|f| self.default_button(f))
                .is_some_and(|b| b.node == node);
        Some(Traits {
            disabled: Some(c.disabled),
            checked: matches!(c.kind, Kind::Checkbox | Kind::Radio) && c.checked,
            indeterminate: c.kind == Kind::Radio
                && !self
                    .group_of(node)
                    .iter()
                    .any(|n| self.get(*n).is_some_and(|c| c.checked)),
            required: checks.then_some(c.required),
            writable: c.is_writable(),
            placeholder_shown: c.has_placeholder && c.value.is_empty(),
            default: first_button
                || (matches!(c.kind, Kind::Checkbox | Kind::Radio) && c.first_checked),
            valid: (checks && !c.disabled && !c.read_only).then(|| self.complaint(c).is_none()),
            touched: c.touched,
        })
    }

    /// The elements [`Forms::traits`] has something to say about.
    pub fn known(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.at
            .keys()
            .chain(&self.sets)
            .chain(self.options.keys())
            .copied()
            .chain(self.own.iter().map(|o| o.node))
    }

    /// The names and values a form sends when `button` sends it (HTML "constructing the
    /// entry list"). `at` is where in it a picture button was pressed.
    #[must_use]
    pub fn entries(
        &self,
        form: NodeId,
        button: Option<NodeId>,
        at: (i32, i32),
    ) -> Vec<(String, String)> {
        named(&self.sent(form, button, at))
    }

    /// The same, with the files as they are.
    #[must_use]
    pub fn sent(
        &self,
        form: NodeId,
        button: Option<NodeId>,
        at: (i32, i32),
    ) -> Vec<(String, Sent)> {
        let mut out: Vec<(String, Sent)> = Vec::new();
        for c in &self.controls {
            if c.form != Some(form) || c.disabled || c.aside {
                continue;
            }
            if c.kind.is_button() && button != Some(c.node) {
                continue;
            }
            if c.kind == Kind::Image {
                let dot = if c.name.is_empty() { "" } else { "." };
                let mut add = |to: &str, n: i32| {
                    out.push((format!("{}{dot}{to}", c.name), Sent::Text(n.to_string())));
                };
                add("x", at.0);
                add("y", at.1);
                continue;
            }
            if c.name.is_empty() {
                continue;
            }
            if c.kind == Kind::File {
                let all = c.files.iter().cloned().map(Some);
                let none = c.files.is_empty().then_some(None);
                out.extend(all.chain(none).map(|f| (c.name.clone(), Sent::File(f))));
                continue;
            }
            let mut add = |v: &str| out.push((c.name.clone(), Sent::Text(v.to_string())));
            match c.kind {
                Kind::Checkbox | Kind::Radio => {
                    if c.checked {
                        add(&c.value);
                    }
                }
                Kind::Menu | Kind::List { .. } => {
                    for o in c.choices.iter().filter(|o| o.selected && !o.disabled) {
                        add(&o.value);
                    }
                }
                Kind::Hidden if c.name.eq_ignore_ascii_case("_charset_") => add("UTF-8"),
                Kind::Text(_) => add(&sanitize(c.kind, &c.value)),
                _ => add(&c.value),
            }
        }
        let own = self.own.iter().filter(|o| o.form == Some(form));
        let own = own.flat_map(|o| o.entries.iter().cloned());
        out.extend(own.map(|(n, v)| (n, Sent::Text(v))));
        out
    }

    /// Whether sending a form with `button` answers the dialog it is in, and goes nowhere.
    #[must_use]
    pub fn answers_dialog(&self, form: NodeId, button: Option<NodeId>) -> bool {
        let own = self.forms.get(&form).map(|f| f.method.clone());
        let button = button
            .and_then(|b| self.get(b))
            .filter(|b| b.kind.submits());
        let method = button.and_then(|b| b.over.method.clone()).or(own);
        method.is_some_and(|m| m.eq_ignore_ascii_case("dialog"))
    }

    /// What sending a form with `button` amounts to (HTML "form submission algorithm").
    /// `None` when it goes nowhere: `method=dialog`, or no such form.
    #[must_use]
    pub fn submission(
        &self,
        form: NodeId,
        button: Option<NodeId>,
        at: (i32, i32),
    ) -> Option<Submission> {
        self.submission_with(form, button, at, |sent| sent)
    }

    /// The same, with what `seen` makes of what the form sends.
    #[must_use]
    pub fn submission_with(
        &self,
        form: NodeId,
        button: Option<NodeId>,
        at: (i32, i32),
        seen: impl FnOnce(Vec<(String, Sent)>) -> Vec<(String, Sent)>,
    ) -> Option<Submission> {
        let facts = self.forms.get(&form)?;
        let button = button
            .and_then(|b| self.get(b))
            .filter(|b| b.kind.submits());
        let over = button.map(|b| &b.over);
        let pick = |own: &str, over: Option<&Option<String>>| {
            over.and_then(Clone::clone)
                .unwrap_or_else(|| own.to_string())
        };
        let method = pick(&facts.method, over.map(|o| &o.method)).to_ascii_lowercase();
        if method == "dialog" {
            return None;
        }
        let sent = seen(self.sent(form, button.map(|b| b.node), at));
        let entries = named(&sent);
        let send = if method == "post" {
            let enctype = pick(&facts.enctype, over.map(|o| &o.enctype)).to_ascii_lowercase();
            let (content_type, body) = match enctype.as_str() {
                "multipart/form-data" => multipart(&sent),
                "text/plain" => ("text/plain".to_string(), plain(&entries).into_bytes()),
                _ => (
                    "application/x-www-form-urlencoded".to_string(),
                    urlencoded(&entries).into_bytes(),
                ),
            };
            Send::Post { content_type, body }
        } else {
            Send::Get {
                query: urlencoded(&entries),
            }
        };
        Some(Submission {
            action: pick(&facts.action, over.map(|o| &o.action))
                .trim()
                .to_string(),
            send,
            target: pick(&facts.target, over.map(|o| &o.target)),
            quiet: facts.quiet,
        })
    }
}

/// Whether a field of this kind may name a `<datalist>`. One for a date has its calendar.
fn takes_hints(kind: Kind) -> bool {
    matches!(kind, Kind::Text(k) if k != TextKind::Password && !k.is_when())
}

/// Take an `<option>` of a `<datalist>` in: what it puts into the field, with what the page
/// says of it beside that.
fn read_hint(arena: &Arena, id: NodeId, node: &Node, into: &mut Vec<Choice>) {
    let text = collapse(&text_of(arena, id));
    let value = attr(node, "value").map_or_else(|| text.clone(), str::to_string);
    let value = cap(one_line(&value));
    if value.is_empty() || attr(node, "disabled").is_some() || into.len() >= MAX_CHOICES {
        return;
    }
    let says = attr(node, "label").map_or(text, collapse);
    let label = if says.is_empty() || says == value {
        value.clone()
    } else {
        format!("{value} \u{b7} {says}")
    };
    into.push(Choice {
        label,
        value,
        disabled: false,
        group: None,
        selected: false,
        default: false,
    });
}

fn new_control(
    arena: &Arena,
    id: NodeId,
    node: &Node,
    element: &str,
    kind: Kind,
    up: &Above,
    tab_index: Option<i32>,
) -> Control {
    let has = |n: &str| attr(node, n).is_some();
    let own = |n: &str| attr(node, n).map(str::to_string);
    let raw = if element == "textarea" {
        arena
            .child_ids(id)
            .filter_map(|c| arena.get(c)?.text().map(|t| t.to_string()))
            .collect()
    } else {
        attr(node, "value").unwrap_or("").to_string()
    };
    let label = match (element, kind) {
        ("input", Kind::Submit) => own("value").unwrap_or_else(|| "Submit".to_string()),
        ("input", Kind::Reset) => own("value").unwrap_or_else(|| "Reset".to_string()),
        ("input", Kind::Button) => raw.clone(),
        ("input", Kind::Image) => own("alt").unwrap_or_else(|| "Submit".to_string()),
        ("input", Kind::File) if has("multiple") => "Choose files".to_string(),
        ("input", Kind::File) => "Choose a file".to_string(),
        _ => String::new(),
    };
    let is_when = matches!(kind, Kind::Text(k) if k.is_when());
    let counts = is_when || matches!(kind, Kind::Range | Kind::Text(TextKind::Number));
    let num = |n: &str| attr(node, n).and_then(|v| reads(kind, v));
    // `step=any` is no step at all; a missing or senseless one is 1.
    let any = attr(node, "step").is_some_and(|s| s.trim().eq_ignore_ascii_case("any"));
    let (unit, usual, _) = step_facts(kind);
    let step = (counts && !any).then(|| {
        attr(node, "step")
            .and_then(|s| number(s.trim()))
            .filter(|s| *s > 0.0)
            .map_or(usual, |s| s * unit)
    });
    let mut value = cap(sanitize(kind, &raw));
    if matches!(kind, Kind::Checkbox | Kind::Radio) && !has("value") {
        value = "on".to_string();
    }
    if kind == Kind::File {
        value.clear();
    }
    let checked = matches!(kind, Kind::Checkbox | Kind::Radio) && has("checked");
    let mut c = Control {
        node: id,
        kind,
        is_input: element == "input",
        name: own("name").unwrap_or_default(),
        form: None,
        tree: None,
        disabled: has("disabled") || up.disabled,
        read_only: has("readonly") && kind.is_text(),
        required: has("required"),
        has_placeholder: has("placeholder")
            && !is_when
            && matches!(kind, Kind::Text(_) | Kind::Area { .. }),
        placeholder: match kind {
            // How a date is typed is ours to say, not the page's.
            Kind::Text(k) if is_when => hint(k).to_string(),
            Kind::Text(_) => own("placeholder").unwrap_or_default(),
            Kind::Area { .. } => own("placeholder").unwrap_or_default(),
            _ => String::new(),
        },
        label,
        size: count(node, "size")
            .filter(|n| *n > 0)
            .unwrap_or(20)
            .min(1000),
        autofocus: has("autofocus"),
        max_length: count(node, "maxlength")
            .filter(|_| kind.is_text() && !counts)
            .map(|n| n as usize),
        min_length: count(node, "minlength")
            .filter(|_| kind.is_text())
            .map(|n| n as usize),
        pattern: attr(node, "pattern")
            .filter(|_| matches!(kind, Kind::Text(k) if k.takes_pattern()))
            .map(|p| (p.to_string(), own("title").unwrap_or_default())),
        min: num("min"),
        max: num("max"),
        step,
        tab_index,
        over: Overrides {
            action: own("formaction"),
            method: own("formmethod"),
            enctype: own("formenctype"),
            target: own("formtarget"),
            no_validate: has("formnovalidate"),
        },
        value,
        checked,
        choices: Vec::new(),
        hints: Arc::default(),
        files: Vec::new(),
        many: has("multiple"),
        accept: own("accept").unwrap_or_default(),
        touched: false,
        given: false,
        first_value: String::new(),
        wrong: String::new(),
        first_checked: checked,
        aside: up.aside,
    };
    if kind == Kind::Range {
        let half = c.halfway();
        c.settle(number(c.value.trim()).unwrap_or(half));
    }
    c.first_value.clone_from(&c.value);
    c
}

/// HTML's valid e-mail address, which is a little looser and a little tighter than
/// what mail allows.
fn is_email(s: &str) -> bool {
    let Some((name, host)) = s.split_once('@') else {
        return false;
    };
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b));
    let label_ok = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    name_ok && host.split('.').all(label_ok)
}

/// Whether `s` begins like an absolute address. Whether it leads anywhere is for the
/// site to say.
fn is_url(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
            && !rest.is_empty()
            && !s.contains(char::is_whitespace)
    })
}

/// Every newline as CR LF, as the encodings send them.
fn crlf(s: &str) -> String {
    lines(s).replace('\n', "\r\n")
}

fn push_encoded(out: &mut String, s: &str) {
    use std::fmt::Write as _;
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => {
                out.push(char::from(b));
            }
            _ => {
                // Writing to a string cannot fail.
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

/// The `application/x-www-form-urlencoded` serializer (URL standard section 5.2).
#[must_use]
pub fn urlencoded(entries: &[(String, String)]) -> String {
    let mut out = String::new();
    for (name, value) in entries {
        if !out.is_empty() {
            out.push('&');
        }
        push_encoded(&mut out, &crlf(name));
        out.push('=');
        push_encoded(&mut out, &crlf(value));
    }
    out
}

fn plain(entries: &[(String, String)]) -> String {
    entries
        .iter()
        .map(|(n, v)| format!("{}={}\r\n", crlf(n), crlf(v)))
        .collect()
}

/// The entries where only text can be sent, which has the names of files.
fn named(sent: &[(String, Sent)]) -> Vec<(String, String)> {
    let text = |s: &Sent| match s {
        Sent::Text(t) => t.clone(),
        Sent::File(f) => f.as_ref().map_or_else(String::new, |f| f.name.clone()),
    };
    sent.iter().map(|(n, s)| (n.clone(), text(s))).collect()
}

/// `multipart/form-data`, and the content type that names its boundary.
fn multipart(entries: &[(String, Sent)]) -> (String, Vec<u8>) {
    // A boundary has to be something the form does not say. Counting up finds one
    // without a random number, which would only be one more thing to tell visits apart by.
    let mut n = 0u32;
    let boundary = loop {
        let b = format!("----form-boundary-{n:08}");
        let holds = |v: &Sent| match v {
            Sent::Text(t) => t.contains(&b),
            Sent::File(None) => false,
            Sent::File(Some(f)) => f.bytes.windows(b.len()).any(|w| w == b.as_bytes()),
        };
        if !entries.iter().any(|(k, v)| k.contains(&b) || holds(v)) {
            break b;
        }
        n = n.wrapping_add(1);
    };
    let quoted = |s: &str| {
        crlf(s)
            .replace('\r', "%0D")
            .replace('\n', "%0A")
            .replace('"', "%22")
    };
    let mut out = Vec::new();
    for (name, value) in entries {
        let name = quoted(name);
        let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
        out.extend_from_slice(head.as_bytes());
        match value {
            Sent::Text(t) => out.extend_from_slice(format!("\r\n\r\n{}", crlf(t)).as_bytes()),
            Sent::File(f) => {
                let f = f.as_ref();
                let kind = f.map_or("", |f| f.kind.as_str());
                let kind = if kind.is_empty() {
                    "application/octet-stream"
                } else {
                    kind
                };
                let called = quoted(f.map_or("", |f| f.name.as_str()));
                let head = format!("; filename=\"{called}\"\r\nContent-Type: {kind}\r\n\r\n");
                out.extend_from_slice(head.as_bytes());
                out.extend_from_slice(f.map_or(&[][..], |f| &f.bytes));
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), out)
}
