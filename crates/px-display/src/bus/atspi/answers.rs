//! What is answered to a program that asks for something of the window, or has it used.

use std::sync::Arc;

use px_ui::geom::{Point, Rect};
use px_ui::tell::{Id, Kind, Marks, Part, Thing, Tri, Use, WINDOW};

use super::text::{self, Span};
use super::{MOST_WORDS, NOTHING, PROPERTIES, ROOT, Shared, Stands, on_screen};
use crate::bus::wire::{Message, Reader, Writer};
use crate::tree::{Step, Tree};

/// The most that is given for one search.
const MOST_FOUND: usize = 20_000;

/// A program on the bus and something in it.
pub type Object = (String, String);

pub fn put_object(w: &mut Writer, whose: &str, path: &str) {
    w.group(|w| {
        w.str(whose);
        w.str(path);
    });
}

pub fn object(r: &mut Reader<'_>) -> Option<Object> {
    r.group()?;
    Some((r.str()?.to_owned(), r.str()?.to_owned()))
}

const PLACE: &str = "/org/a11y/atspi/accessible/";

pub fn path_of(id: Id) -> String {
    format!("{PLACE}{}_{}", id.whose, id.key)
}

fn id_of(path: &str) -> Option<Id> {
    let (whose, key) = path.strip_prefix(PLACE)?.split_once('_')?;
    Some(Id {
        whose: whose.parse().ok()?,
        key: key.parse().ok()?,
    })
}

/// Thousandths, as the number that they are.
pub fn whole(thousandths: i64) -> f64 {
    thousandths as f64 / 1000.0
}

// -- what something is --------------------------------------------------------------------

/// By its number and its name, as `AtspiRole` has them.
fn role_of(t: &Thing) -> (u32, &'static str) {
    match t.kind {
        Kind::Window => (23, "frame"),
        Kind::Document => (95, "document web"),
        Kind::Dialog => (16, "dialog"),
        Kind::Group if t.id.whose == 0 => (39, "panel"),
        Kind::Group => (85, "section"),
        Kind::Part(_) => (110, "landmark"),
        Kind::Heading(_) => (83, "heading"),
        Kind::Text => (116, "static"),
        Kind::Picture => (27, "image"),
        Kind::Link => (88, "link"),
        Kind::Button if t.check.is_some() => (62, "toggle button"),
        Kind::Button => (43, "push button"),
        Kind::Field if t.is.has(Marks::SECRET) => (40, "password text"),
        Kind::Field => (79, "entry"),
        Kind::Check => (7, "check box"),
        Kind::Radio => (44, "radio button"),
        Kind::Choice => (11, "combo box"),
        Kind::List => (31, "list"),
        Kind::Item => (32, "list item"),
        Kind::Table => (55, "table"),
        Kind::Row => (90, "table row"),
        Kind::Cell => (56, "table cell"),
        Kind::Head => (57, "table column header"),
        Kind::Tabs => (38, "page tab list"),
        Kind::Tab => (37, "page tab"),
        Kind::Bar => (63, "tool bar"),
        Kind::Menu => (33, "menu"),
        Kind::MenuItem if t.check.is_some() => (8, "check menu item"),
        Kind::MenuItem => (35, "menu item"),
        Kind::Slider => (51, "slider"),
        Kind::Stepper => (52, "spin button"),
        Kind::Progress => (42, "progress bar"),
        Kind::Tree => (65, "tree"),
        Kind::TreeItem => (91, "tree item"),
        Kind::Line => (50, "separator"),
        Kind::Status => (54, "status bar"),
    }
}

const APPLICATION: (u32, &str) = (75, "application");

/// How something stands: a bit for each of `AtspiStateType`.
fn state_of(t: &Thing, focus: Option<Id>, stands: Stands) -> u64 {
    let is = |mark| t.is.has(mark);
    let is_window = t.id == WINDOW;
    let is_field = t.kind == Kind::Field;
    let opens = t.open.is_some();
    let all = [
        (1, is_window && stands.is_active),
        (4, t.check == Some(Tri::On)),
        (5, t.open == Some(false)),
        (7, is_field && !is(Marks::FIXED) && !is(Marks::OFF)),
        (8, !is(Marks::OFF)),
        (9, opens),
        (10, t.open == Some(true)),
        (11, is(Marks::STOP) || matches!(t.kind, Kind::Document)),
        (12, focus == Some(t.id)),
        (20, t.kind == Kind::Button && t.check == Some(Tri::On)),
        (21, is_window),
        (22, t.chosen.is_some()),
        (23, t.chosen == Some(true)),
        (24, !is(Marks::OFF)),
        // It is on the screen when it has a place there.
        (25, is_window || !t.place.is_empty()),
        (30, is_window || !t.place.is_empty()),
        (32, t.check == Some(Tri::Partly)),
        (33, is(Marks::NEEDED)),
        (36, is(Marks::WRONG)),
        (41, t.check.is_some()),
        (42, t.kind == Kind::Choice),
        (43, is(Marks::FIXED)),
    ];
    let set = |all: u64, (bit, is): (u32, bool)| if is { all | 1 << bit } else { all };
    all.into_iter().fold(0, set)
}

/// What a program that knows pages wants to know besides.
fn attributes_of(t: &Thing) -> Vec<(&'static str, String)> {
    let mut all = Vec::new();
    let part = |p: Part| match p {
        Part::Main => "main",
        Part::Navigation => "navigation",
        Part::Search => "search",
        Part::Form => "form",
        Part::Other => "region",
    };
    match t.kind {
        Kind::Heading(level) => all.push(("level", level.to_string())),
        Kind::Part(p) => all.push(("xml-roles", part(p).to_owned())),
        _ => {}
    }
    if t.is.has(Marks::LIVE) {
        let how = if t.is.has(Marks::URGENT) {
            "assertive"
        } else {
            "polite"
        };
        all.push(("live", how.to_owned()));
    }
    all
}

/// What is there to be read by the letter, if it is anything.
pub fn words_of(t: &Thing) -> Option<&str> {
    match t.kind {
        Kind::Field | Kind::Stepper => Some(t.value.as_deref().unwrap_or("")),
        Kind::Text | Kind::Heading(_) | Kind::Link | Kind::Item | Kind::Cell | Kind::Head => {
            Some(t.name.as_str()).filter(|n| !n.is_empty())
        }
        _ => None,
    }
}

/// Whether what is in it can be put there.
fn is_filled(t: &Thing) -> bool {
    t.kind == Kind::Field && !t.is.has(Marks::FIXED) && !t.is.has(Marks::OFF)
}

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const APPLICATIONS: &str = "org.a11y.atspi.Application";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const VALUE: &str = "org.a11y.atspi.Value";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE: &str = "org.a11y.atspi.EditableText";
const SELECTION: &str = "org.a11y.atspi.Selection";
const DOCUMENT: &str = "org.a11y.atspi.Document";
const COLLECTION: &str = "org.a11y.atspi.Collection";

/// What can be asked of it.
fn interfaces_of(tree: &Tree, t: &Thing) -> Vec<&'static str> {
    let all = [
        (ACCESSIBLE, true),
        (COMPONENT, true),
        (COLLECTION, true),
        (ACTION, t.is.has(Marks::PRESSED)),
        (VALUE, t.amount.is_some()),
        (TEXT, words_of(t).is_some()),
        (EDITABLE, is_filled(t)),
        (SELECTION, !chosen_from(tree, t.id).is_empty()),
        (DOCUMENT, t.kind == Kind::Document),
    ];
    all.into_iter()
        .filter(|(_, is)| *is)
        .map(|(n, _)| n)
        .collect()
}

/// Of what is in it, those of which one is chosen.
fn chosen_from(tree: &Tree, id: Id) -> Vec<Id> {
    let mut all = tree.inner(id);
    all.retain(|id| tree.thing(*id).is_some_and(|t| t.chosen.is_some()));
    all
}

fn is_chosen(tree: &Tree, id: &Id) -> bool {
    tree.thing(*id).is_some_and(|t| t.chosen == Some(true))
}

fn number(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn nth(all: &[Id], n: i32) -> Option<Id> {
    all.get(usize::try_from(n).ok()?).copied()
}

// -- searching ----------------------------------------------------------------------------

/// What a program looks for: each of these, some of them, or none.
struct Wanted {
    states: (u64, i32),
    attributes: (Vec<(String, String)>, i32),
    roles: ([u32; 5], i32),
    interfaces: (Vec<String>, i32),
    not: bool,
}

impl Wanted {
    fn read(r: &mut Reader<'_>) -> Option<Wanted> {
        r.group()?;
        let bits = |all: Vec<i32>| {
            let mut words = [0u32; 5];
            for (w, n) in words.iter_mut().zip(all) {
                *w = n.cast_unsigned();
            }
            words
        };
        let [low, high, ..] = bits(r.each(4, Reader::i32)?);
        let states = (u64::from(high) << 32 | u64::from(low), r.i32()?);
        let pair = |r: &mut Reader<'_>| {
            r.group()?;
            Some((r.str()?.to_owned(), r.str()?.to_owned()))
        };
        let attributes = (r.each(8, pair)?, r.i32()?);
        let roles = (bits(r.each(4, Reader::i32)?), r.i32()?);
        let name = |r: &mut Reader<'_>| r.str().map(str::to_owned);
        let interfaces = (r.each(4, name)?, r.i32()?);
        Some(Wanted {
            states,
            attributes,
            roles,
            interfaces,
            not: r.bool()?,
        })
    }

    fn is(&self, tree: &Tree, t: &Thing, stands: Stands) -> bool {
        // All of them, any, or none. Of nothing there is all, and any.
        let by = |how: i32, asked: usize, has: usize| match how {
            2 => asked == 0 || has > 0,
            3 => has == 0,
            _ => has == asked,
        };
        let count = |n: u64| n.count_ones() as usize;
        let state = state_of(t, tree.focus(), stands);
        let (wants, how) = self.states;
        let states = by(how, count(wants), count(wants & state));

        let mine = attributes_of(t);
        let (wants, how) = &self.attributes;
        // A value may name some of which it is to be one.
        let has = |(k, v): &&(String, String)| {
            let is = |(name, value): &(&str, String)| name == k && v.split(':').any(|v| v == value);
            mine.iter().any(is)
        };
        let attributes = by(*how, wants.len(), wants.iter().filter(has).count());

        let role = role_of(t).0;
        let (wants, how) = self.roles;
        let asked = wants.iter().map(|w| w.count_ones() as usize).sum();
        let word = usize::try_from(role / 32).ok().and_then(|n| wants.get(n));
        let has = word.is_some_and(|w| w >> (role % 32) & 1 == 1);
        // Nothing is two things at once, so that for each of them one is enough.
        let how = if how == 1 { 2 } else { how };
        let roles = by(how, asked, usize::from(has));

        let mine = interfaces_of(tree, t);
        let (wants, how) = &self.interfaces;
        let has = |w: &&String| {
            let last = |n: &str| n.rsplit('.').next().unwrap_or(n).to_ascii_lowercase();
            mine.iter().any(|m| last(m) == last(w))
        };
        let interfaces = by(*how, wants.len(), wants.iter().filter(has).count());
        (states && attributes && roles && interfaces) != self.not
    }
}

// -- answering ----------------------------------------------------------------------------

/// Why something is not answered, by the name that errors have on the bus.
type Refusal = &'static str;
const NO_SUCH: Refusal = "UnknownMethod";
const NOT_THERE: Refusal = "UnknownObject";
const UNCLEAR: Refusal = "InvalidArgs";
const NO_PROPERTY: Refusal = "UnknownProperty";

pub struct Speaker {
    shared: Arc<Shared>,
    /// Our name on the bus.
    me: String,
    /// What all programs are in.
    pub desktop: Object,
    /// The number that the registry has given us.
    number: i32,
}

/// A value of a property.
enum Say {
    Words(String),
    Number(i32),
    Real(f64),
    Thing(Object),
}

impl Say {
    fn put(&self, w: &mut Writer) {
        match self {
            Say::Words(t) => w.variant("s", |w| w.str(t)),
            Say::Number(n) => w.variant("i", |w| w.i32(*n)),
            Say::Real(n) => w.variant("d", |w| w.f64(*n)),
            Say::Thing((whose, path)) => w.variant("(so)", |w| put_object(w, whose, path)),
        }
    }
}

/// What somebody asks for: the program itself, or something in its window.
#[derive(Clone, Copy)]
struct Asked<'a> {
    tree: &'a Tree,
    /// `None` for the program.
    thing: Option<&'a Thing>,
    call: &'a Message,
}

impl Speaker {
    pub fn new(shared: Arc<Shared>, me: String) -> Speaker {
        Speaker {
            shared,
            me,
            desktop: (super::REGISTRY.to_owned(), ROOT.to_owned()),
            number: 0,
        }
    }

    pub fn answer(&mut self, call: &Message) -> Message {
        self.try_answer(call)
            .unwrap_or_else(|why| call.refusal(why))
    }

    fn try_answer(&mut self, call: &Message) -> Result<Message, Refusal> {
        if call.interface == "org.freedesktop.DBus.Peer" && call.member == "Ping" {
            return Ok(call.answer());
        }
        // All that we would have kept for it, which is nothing: it asks as it goes.
        if call.interface == "org.a11y.atspi.Cache" && call.member == "GetItems" {
            return Ok(call
                .answer()
                .with("a((so)(so)(so)iiassusau)", |w| w.array(8, |_| {})));
        }
        let tree = self.shared.tree();
        let thing = if call.path == ROOT {
            None
        } else {
            let id = id_of(&call.path).ok_or(NOT_THERE)?;
            Some(tree.thing(id).ok_or(NOT_THERE)?)
        };
        let asked = Asked {
            tree: &tree,
            thing,
            call,
        };
        // Whoever goes on from the program itself wants to know what is in the window.
        let looks_in = matches!(call.member.as_str(), "GetChildren" | "GetChildAtIndex");
        if thing.is_some() || looks_in {
            self.shared.ask();
        }
        match call.interface.as_str() {
            PROPERTIES => self.properties(asked),
            ACCESSIBLE => self.accessible(asked),
            APPLICATIONS if thing.is_none() && call.member == "GetLocale" => {
                Ok(call.answer().with("s", |w| w.str("")))
            }
            name => {
                let thing = thing.ok_or(NO_SUCH)?;
                if !interfaces_of(&tree, thing).contains(&name) {
                    return Err(NO_SUCH);
                }
                match name {
                    COMPONENT => self.component(asked, thing),
                    ACTION => self.action(call, thing),
                    TEXT => self.text(call, thing),
                    EDITABLE => self.editable(call, thing),
                    SELECTION => self.selection(asked, thing),
                    DOCUMENT => document(call),
                    COLLECTION => self.collection(asked, thing),
                    _ => Err(NO_SUCH),
                }
            }
        }
    }

    fn object(&self, id: Option<Id>) -> Object {
        let path = id.map_or_else(|| NOTHING.to_owned(), path_of);
        (self.me.clone(), path)
    }

    fn put(&self, w: &mut Writer, id: Option<Id>) {
        let (whose, path) = self.object(id);
        put_object(w, &whose, &path);
    }

    fn put_all(&self, call: &Message, all: &[Id]) -> Message {
        let each = |w: &mut Writer| all.iter().for_each(|id| self.put(w, Some(*id)));
        call.answer().with("a(so)", |w| w.array(8, each))
    }

    fn inner(&self, a: Asked<'_>) -> Vec<Id> {
        a.thing.map_or_else(|| vec![WINDOW], |t| a.tree.inner(t.id))
    }

    // -- properties --

    fn property(&self, a: Asked<'_>, interface: &str, name: &str) -> Option<Say> {
        let words = |t: &str| Some(Say::Words(t.to_owned()));
        let n = |n: usize| Some(Say::Number(number(n)));
        let Some(t) = a.thing else {
            return match (interface, name) {
                (ACCESSIBLE, "Name") => words(&self.shared.name),
                (ACCESSIBLE, "Description" | "Locale" | "AccessibleId" | "HelpText") => words(""),
                (ACCESSIBLE, "Parent") => Some(Say::Thing(self.desktop.clone())),
                (ACCESSIBLE, "ChildCount") => n(1),
                (APPLICATIONS, "ToolkitName") => words("px"),
                (APPLICATIONS, "Version") => words(env!("CARGO_PKG_VERSION")),
                (APPLICATIONS, "AtspiVersion") => words("2.1"),
                (APPLICATIONS, "Id") => Some(Say::Number(self.number)),
                _ => None,
            };
        };
        match (interface, name) {
            (ACCESSIBLE, "Name") if t.id == WINDOW && t.name.is_empty() => words(&self.shared.name),
            (ACCESSIBLE, "Name") => words(&t.name),
            (ACCESSIBLE, "Description") => words(&t.about),
            (ACCESSIBLE, "Locale" | "HelpText") => words(""),
            (ACCESSIBLE, "AccessibleId") => {
                Some(Say::Words(format!("{}_{}", t.id.whose, t.id.key)))
            }
            (ACCESSIBLE, "Parent") if t.id == WINDOW => {
                Some(Say::Thing((self.me.clone(), ROOT.to_owned())))
            }
            (ACCESSIBLE, "Parent") => Some(Say::Thing(self.object(Some(t.parent)))),
            (ACCESSIBLE, "ChildCount") => n(self.inner(a).len()),
            (ACTION, "NActions") => n(usize::from(t.is.has(Marks::PRESSED))),
            (TEXT, "CharacterCount") => Some(Say::Number(text::long(words_of(t)?))),
            (TEXT, "CaretOffset") => {
                let at = t.caret.map_or(-1, |[_, to]| number(to));
                words_of(t).map(|_| Say::Number(at))
            }
            (SELECTION, "NSelectedChildren") => {
                let all = chosen_from(a.tree, t.id);
                n(all.iter().filter(|id| is_chosen(a.tree, id)).count())
            }
            (DOCUMENT, "CurrentPageNumber" | "PageCount") => Some(Say::Number(-1)),
            (VALUE, _) => {
                let amount = t.amount?;
                match name {
                    "MinimumValue" => Some(Say::Real(whole(amount.least))),
                    "MaximumValue" => Some(Say::Real(whole(amount.most))),
                    "MinimumIncrement" => Some(Say::Real(0.0)),
                    "CurrentValue" => Some(Say::Real(whole(amount.now))),
                    "Text" => words(t.value.as_deref().unwrap_or("")),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn properties(&mut self, a: Asked<'_>) -> Result<Message, Refusal> {
        let mut r = a.call.read();
        let interface = r.str().ok_or(UNCLEAR)?;
        match a.call.member.as_str() {
            "Get" => {
                let name = r.str().ok_or(UNCLEAR)?;
                let value = self.property(a, interface, name).ok_or(NO_PROPERTY)?;
                Ok(a.call.answer().with("v", |w| value.put(w)))
            }
            "GetAll" => {
                let names: &[&str] = match interface {
                    ACCESSIBLE => &[
                        "Name",
                        "Description",
                        "Parent",
                        "ChildCount",
                        "Locale",
                        "AccessibleId",
                        "HelpText",
                    ],
                    APPLICATIONS => &["ToolkitName", "Version", "AtspiVersion", "Id"],
                    ACTION => &["NActions"],
                    TEXT => &["CharacterCount", "CaretOffset"],
                    SELECTION => &["NSelectedChildren"],
                    DOCUMENT => &["CurrentPageNumber", "PageCount"],
                    VALUE => &[
                        "MinimumValue",
                        "MaximumValue",
                        "MinimumIncrement",
                        "CurrentValue",
                        "Text",
                    ],
                    _ => &[],
                };
                let each = |w: &mut Writer| {
                    for name in names {
                        if let Some(value) = self.property(a, interface, name) {
                            w.group(|w| {
                                w.str(name);
                                value.put(w);
                            });
                        }
                    }
                };
                Ok(a.call.answer().with("a{sv}", |w| w.array(8, each)))
            }
            "Set" => {
                let name = r.str().ok_or(UNCLEAR)?;
                let of = r.signature().ok_or(UNCLEAR)?;
                match (interface, name, of, a.thing) {
                    (APPLICATIONS, "Id", "i", None) => {
                        self.number = r.i32().ok_or(UNCLEAR)?;
                    }
                    (VALUE, "CurrentValue", "d", Some(t)) if t.amount.is_some() => {
                        let to = r.f64().filter(|n| n.is_finite()).ok_or(UNCLEAR)?;
                        let to = (to * 1000.0).round() as i64;
                        if t.is.has(Marks::OFF) || !self.shared.use_it(t.id, Use::Amount(to)) {
                            return Err("Failed");
                        }
                    }
                    _ => return Err(NO_PROPERTY),
                }
                Ok(a.call.answer())
            }
            _ => Err(NO_SUCH),
        }
    }

    // -- what it is, and what is in it --

    fn accessible(&self, a: Asked<'_>) -> Result<Message, Refusal> {
        let answer = a.call.answer();
        let (role, role_name) = a.thing.map_or(APPLICATION, role_of);
        Ok(match a.call.member.as_str() {
            "GetChildAtIndex" => {
                let n = a.call.read().i32().ok_or(UNCLEAR)?;
                let one = nth(&self.inner(a), n);
                answer.with("(so)", |w| self.put(w, one))
            }
            "GetChildren" => self.put_all(a.call, &self.inner(a)),
            "GetIndexInParent" => {
                let id = a.thing.map(|t| t.id);
                let at = match id {
                    None => None,
                    Some(WINDOW) => Some(0),
                    Some(id) => {
                        let around = a.tree.step(id, Step::Out).ok_or(NOT_THERE)?;
                        a.tree.inner(around).iter().position(|one| *one == id)
                    }
                };
                answer.with("i", |w| w.i32(at.map_or(-1, number)))
            }
            "GetRelationSet" => answer.with("a(ua(so))", |w| w.array(8, |_| {})),
            "GetRole" => answer.with("u", |w| w.u32(role)),
            "GetRoleName" | "GetLocalizedRoleName" => answer.with("s", |w| w.str(role_name)),
            "GetState" => {
                let stands = self.stands();
                let of = |t| state_of(t, a.tree.focus(), stands);
                let state = a.thing.map_or(0, of);
                answer.with("au", |w| {
                    w.array(4, |w| {
                        w.u32((state & 0xffff_ffff) as u32);
                        w.u32((state >> 32) as u32);
                    });
                })
            }
            "GetAttributes" => put_pairs(answer, &a.thing.map(attributes_of).unwrap_or_default()),
            "GetApplication" => answer.with("(so)", |w| put_object(w, &self.me, ROOT)),
            "GetInterfaces" => {
                let of = |t| interfaces_of(a.tree, t);
                let all = a.thing.map_or_else(|| vec![ACCESSIBLE, APPLICATIONS], of);
                answer.with("as", |w| {
                    w.array(4, |w| all.iter().for_each(|name| w.str(name)));
                })
            }
            _ => return Err(NO_SUCH),
        })
    }

    fn stands(&self) -> Stands {
        *super::lock(&self.shared.stands)
    }

    /// Where it is, as it is asked for: on the screen, in the window, or in what it is in.
    fn place(&self, a: Asked<'_>, t: &Thing, how: u32) -> Rect {
        match how {
            0 => on_screen(t.place, self.stands()),
            2 => {
                let around = a.tree.thing(t.parent).map(|p| p.place).unwrap_or_default();
                let (x, y) = (around.x.saturating_neg(), around.y.saturating_neg());
                let corner = (x, y);
                on_screen(
                    t.place,
                    Stands {
                        corner,
                        ..Stands::default()
                    },
                )
            }
            _ => t.place,
        }
    }

    /// The point of the window's frame that is meant.
    fn point(&self, a: Asked<'_>, t: &Thing, r: &mut Reader<'_>) -> Option<Point> {
        let (x, y, how) = (r.i32()?, r.i32()?, r.u32()?);
        let (dx, dy) = match how {
            0 => self.stands().corner,
            2 => a.tree.thing(t.parent).map(|p| (-p.place.x, -p.place.y))?,
            _ => (0, 0),
        };
        Some(Point {
            x: x.saturating_sub(dx),
            y: y.saturating_sub(dy),
        })
    }

    fn component(&self, a: Asked<'_>, t: &Thing) -> Result<Message, Refusal> {
        let answer = a.call.answer();
        let mut r = a.call.read();
        let done = |is: bool| a.call.answer().with("b", |w| w.bool(is));
        Ok(match a.call.member.as_str() {
            "Contains" => {
                let at = self.point(a, t, &mut r).ok_or(UNCLEAR)?;
                done(t.place.contains(at))
            }
            "GetAccessibleAtPoint" => {
                let at = self.point(a, t, &mut r).ok_or(UNCLEAR)?;
                let mut found = a.tree.at(at.x, at.y);
                // What is in it already says as much.
                while let Some(id) = found.filter(|id| a.tree.is_said(*id)) {
                    found = a.tree.step(id, Step::Out);
                }
                answer.with("(so)", |w| self.put(w, found))
            }
            "GetExtents" => {
                let p = self.place(a, t, r.u32().ok_or(UNCLEAR)?);
                answer.with("(iiii)", |w| {
                    w.group(|w| [p.x, p.y, p.w, p.h].into_iter().for_each(|n| w.i32(n)));
                })
            }
            "GetPosition" => {
                let p = self.place(a, t, r.u32().ok_or(UNCLEAR)?);
                answer.with("ii", |w| [p.x, p.y].into_iter().for_each(|n| w.i32(n)))
            }
            "GetSize" => {
                let p = t.place;
                answer.with("ii", |w| [p.w, p.h].into_iter().for_each(|n| w.i32(n)))
            }
            // The window, or what is in one.
            "GetLayer" => answer.with("u", |w| w.u32(if t.id == WINDOW { 7 } else { 3 })),
            "GetMDIZOrder" => answer.with("n", |w| w.bytes.extend([0xff, 0xff])),
            "GetAlpha" => answer.with("d", |w| w.f64(1.0)),
            "GrabFocus" => {
                let can = t.is.has(Marks::STOP) && !t.is.has(Marks::OFF);
                done(can && self.shared.use_it(t.id, Use::Focus))
            }
            "ScrollTo" | "ScrollToPoint" => {
                done(t.id.whose != 0 && self.shared.use_it(t.id, Use::Show))
            }
            "SetExtents" | "SetPosition" | "SetSize" => done(false),
            _ => return Err(NO_SUCH),
        })
    }

    // -- using it --

    fn press(&self, t: &Thing) -> bool {
        t.is.has(Marks::PRESSED) && !t.is.has(Marks::OFF) && self.shared.use_it(t.id, Use::Press)
    }

    fn action(&self, call: &Message, t: &Thing) -> Result<Message, Refusal> {
        let answer = call.answer();
        let name = if t.kind == Kind::Link {
            "jump"
        } else {
            "press"
        };
        if call.member == "GetActions" {
            return Ok(answer.with("a(sss)", |w| {
                w.array(8, |w| {
                    w.group(|w| [name, "", ""].into_iter().for_each(|s| w.str(s)))
                });
            }));
        }
        let is_first = call.read().i32().ok_or(UNCLEAR)? == 0;
        let words = |t: &str| {
            call.answer()
                .with("s", |w| w.str(if is_first { t } else { "" }))
        };
        Ok(match call.member.as_str() {
            "DoAction" => {
                let done = is_first && self.press(t);
                answer.with("b", |w| w.bool(done))
            }
            "GetName" | "GetLocalizedName" => words(name),
            "GetDescription" | "GetKeyBinding" => words(""),
            _ => return Err(NO_SUCH),
        })
    }

    fn text(&self, call: &Message, t: &Thing) -> Result<Message, Refusal> {
        let words = words_of(t).ok_or(NO_SUCH)?;
        let mut r = call.read();
        let answer = call.answer();
        let chosen = t.caret.filter(|[from, to]| from != to);
        let chosen = chosen.map(|[a, b]| (number(a.min(b)), number(a.max(b))));
        let mut next = || r.i32().ok_or(UNCLEAR);
        let no = || call.answer().with("b", |w| w.bool(false));
        let numbers = |all: &[i32]| {
            let types = "i".repeat(all.len());
            call.answer()
                .with(&types, |w| all.iter().for_each(|n| w.i32(*n)))
        };
        let around = |at: i32, span: Option<Span>, by: i32| {
            let found = text::around(words, at, span?, by);
            let (from, to) = found.unwrap_or((-1, -1));
            let found = if from < 0 {
                String::new()
            } else {
                text::part(words, from, to)
            };
            Some(call.answer().with("sii", |w| {
                w.str(&found);
                w.i32(from);
                w.i32(to);
            }))
        };
        Ok(match call.member.as_str() {
            "GetText" => {
                let (from, to) = (next()?, next()?);
                answer.with("s", |w| w.str(&text::part(words, from, to)))
            }
            "GetStringAtOffset" => {
                let (at, span) = (next()?, next()?.cast_unsigned());
                around(at, Span::of(span), 0).ok_or(UNCLEAR)?
            }
            "GetTextAtOffset" | "GetTextBeforeOffset" | "GetTextAfterOffset" => {
                let (at, span) = (next()?, next()?.cast_unsigned());
                let by = match call.member.as_str() {
                    "GetTextBeforeOffset" => -1,
                    "GetTextAfterOffset" => 1,
                    _ => 0,
                };
                around(at, Span::of_old(span), by).ok_or(UNCLEAR)?
            }
            "GetCharacterAtOffset" => {
                let at = usize::try_from(next()?).ok();
                let c = at.and_then(|n| words.chars().nth(n)).map_or(0, u32::from);
                numbers(&[c.cast_signed()])
            }
            "GetAttributes" | "GetAttributeRun" => answer.with("a{ss}ii", |w| {
                w.array(8, |_| {});
                w.i32(0);
                w.i32(text::long(words));
            }),
            "GetDefaultAttributes" | "GetDefaultAttributeSet" => put_pairs(answer, &[]),
            "GetAttributeValue" => answer.with("s", |w| w.str("")),
            // Of the letters of a text it is not told where they are, only of all of them.
            "GetCharacterExtents" => {
                let how = {
                    next()?;
                    next()?.cast_unsigned()
                };
                self.extents(t, how, call)
            }
            "GetRangeExtents" => {
                let how = {
                    next()?;
                    next()?;
                    next()?.cast_unsigned()
                };
                self.extents(t, how, call)
            }
            "GetOffsetAtPoint" => numbers(&[-1]),
            "GetNSelections" => numbers(&[i32::from(chosen.is_some())]),
            "GetSelection" => {
                let (from, to) = chosen.filter(|_| r.i32() == Some(0)).unwrap_or((0, 0));
                numbers(&[from, to])
            }
            "SetCaretOffset" | "AddSelection" | "RemoveSelection" | "SetSelection" => no(),
            "ScrollSubstringTo" | "ScrollSubstringToPoint" => {
                let done = t.id.whose != 0 && self.shared.use_it(t.id, Use::Show);
                answer.with("b", |w| w.bool(done))
            }
            _ => return Err(NO_SUCH),
        })
    }

    fn extents(&self, t: &Thing, how: u32, call: &Message) -> Message {
        let p = if how == 0 {
            on_screen(t.place, self.stands())
        } else {
            t.place
        };
        call.answer().with("iiii", |w| {
            [p.x, p.y, p.w, p.h].into_iter().for_each(|n| w.i32(n))
        })
    }

    fn editable(&self, call: &Message, t: &Thing) -> Result<Message, Refusal> {
        let is = words_of(t).ok_or(NO_SUCH)?;
        let mut r = call.read();
        let new = match call.member.as_str() {
            "SetTextContents" => r.str().ok_or(UNCLEAR)?.to_owned(),
            // What is in a field that nobody is to see is not known here, so that nothing can
            // be put into the middle of it.
            _ if t.is.has(Marks::SECRET) => return Err("Failed"),
            "InsertText" => {
                let (at, words) = (r.i32().ok_or(UNCLEAR)?, r.str().ok_or(UNCLEAR)?);
                format!(
                    "{}{words}{}",
                    text::part(is, 0, at.max(0)),
                    text::part(is, at, -1)
                )
            }
            "DeleteText" => {
                let (from, to) = (r.i32().ok_or(UNCLEAR)?, r.i32().ok_or(UNCLEAR)?);
                let after = if to < 0 {
                    String::new()
                } else {
                    text::part(is, to, -1)
                };
                format!("{}{after}", text::part(is, 0, from.max(0)))
            }
            _ => return Err(NO_SUCH),
        };
        let done = new.len() <= MOST_WORDS && self.shared.use_it(t.id, Use::Fill(new));
        Ok(call.answer().with("b", |w| w.bool(done)))
    }

    fn selection(&self, a: Asked<'_>, t: &Thing) -> Result<Message, Refusal> {
        let answer = a.call.answer();
        let mut all = self.inner(a);
        if a.call.member == "GetSelectedChild" {
            all.retain(|id| is_chosen(a.tree, id));
        }
        debug_assert!(!chosen_from(a.tree, t.id).is_empty());
        let one = a.call.read().i32().and_then(|n| nth(&all, n));
        let is = match a.call.member.as_str() {
            "GetSelectedChild" => return Ok(answer.with("(so)", |w| self.put(w, one))),
            "SelectChild" => one
                .and_then(|id| a.tree.thing(id))
                .is_some_and(|t| self.press(t)),
            "IsChildSelected" => one.is_some_and(|id| is_chosen(a.tree, &id)),
            "DeselectSelectedChild" | "DeselectChild" | "SelectAll" | "ClearSelection" => false,
            _ => return Err(NO_SUCH),
        };
        Ok(answer.with("b", |w| w.bool(is)))
    }

    fn collection(&self, a: Asked<'_>, t: &Thing) -> Result<Message, Refusal> {
        let mut r = a.call.read();
        // Those of which one is given come after it, or before it.
        let from = match a.call.member.as_str() {
            "GetMatches" => None,
            "GetMatchesFrom" | "GetMatchesTo" => Some(id_of(r.str().ok_or(UNCLEAR)?)),
            _ => return Err(NO_SUCH),
        };
        let wanted = Wanted::read(&mut r).ok_or(UNCLEAR)?;
        let order = r.u32().ok_or(UNCLEAR)?;
        let comes_before = a.call.member == "GetMatchesTo";
        if from.is_some() {
            r.u32().ok_or(UNCLEAR)?;
        }
        if comes_before {
            r.bool().ok_or(UNCLEAR)?;
        }
        let most = usize::try_from(r.i32().ok_or(UNCLEAR)?).unwrap_or(0);
        let most = if most == 0 {
            MOST_FOUND
        } else {
            most.min(MOST_FOUND)
        };

        // Not itself.
        let mut all = a.tree.under(t.id);
        all.drain(..all.len().min(1));
        if let Some(from) = from {
            let at = from.and_then(|from| all.iter().position(|id| *id == from));
            match (at, comes_before) {
                (Some(at), false) => drop(all.drain(..=at)),
                (Some(at), true) => all.truncate(at),
                (None, _) => {}
            }
        }
        let stands = self.stands();
        let is = |id: &Id| {
            a.tree
                .thing(*id)
                .is_some_and(|t| wanted.is(a.tree, t, stands))
        };
        let mut found: Vec<Id> = if comes_before {
            let near = all.into_iter().rev().filter(is).take(most);
            let mut found: Vec<Id> = near.collect();
            found.reverse();
            found
        } else {
            all.into_iter().filter(is).take(most).collect()
        };
        // Backwards: every other order is the one that they are read in.
        if matches!(order, 4..=6) {
            found.reverse();
        }
        Ok(self.put_all(a.call, &found))
    }
}

fn put_pairs(answer: Message, all: &[(&str, String)]) -> Message {
    let each = |w: &mut Writer| {
        for (name, value) in all {
            w.group(|w| {
                w.str(name);
                w.str(value);
            });
        }
    };
    answer.with("a{ss}", |w| w.array(8, each))
}

fn document(call: &Message) -> Result<Message, Refusal> {
    let answer = call.answer();
    Ok(match call.member.as_str() {
        "GetLocale" | "GetAttributeValue" => answer.with("s", |w| w.str("")),
        "GetAttributes" => put_pairs(answer, &[]),
        "GetTextSelections" => answer.with("a((so)i(so)ib)", |w| w.array(8, |_| {})),
        "SetTextSelections" => answer.with("b", |w| w.bool(false)),
        _ => return Err(NO_SUCH),
    })
}
