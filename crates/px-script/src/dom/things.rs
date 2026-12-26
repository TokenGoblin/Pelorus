//! What script has that is no node: events, lists, ranges, addresses, watchers.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use px_dom::{NodeId, QualName, RangeId};

use super::events::Event;
use super::host::rt;
use super::{Key, Kind, NUMBER, NUMBER_BITS};

/// Which elements a live list has.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Which {
    /// By qualified name, `*` for all.
    Tag(String),
    /// By namespace (`None` for any) and local name.
    Name(Option<String>, String),
    Class(Vec<String>),
    /// `getElementsByName`.
    Named(String),
    /// What a name on the window is for.
    OnWindow(String),
    /// And one on the document.
    OnDocument(String),
}

pub(crate) enum Thing {
    Event(Box<Event>),
    /// A list that stays as it is.
    List(Vec<NodeId>),
    /// Elements in `root` that there are now. `nodes` when it is a `NodeList`.
    Live {
        root: NodeId,
        which: Which,
        nodes: bool,
    },
    /// The radio buttons of a form that share a name.
    Radios {
        form: NodeId,
        name: String,
    },
    Attr {
        owner: Option<NodeId>,
        name: QualName,
        /// While it is on no element.
        value: String,
    },
    /// `new EventTarget()`.
    Target,
    /// What there is one of, by its interface ([`super::asks`]).
    Single(&'static str),
    /// A `PermissionStatus`, by its name.
    Permission(&'static str),
    Controller {
        signal: Key,
    },
    Signal {
        aborted: bool,
        reason: rt::ScriptValue,
    },
    Range(RangeId),
    Iterator(super::walk::Iterator),
    Walker(super::walk::Walker),
    /// What it calls, and which one it is, counted from the first.
    Observer(u64, u64),
    Record(Box<super::observe::Record>),
    /// An `IntersectionObserver`, a `ResizeObserver`, and what they are told.
    Crossing(Box<super::sight::Crossing>),
    Crossed(Box<super::sight::Crossed>),
    Sizing(Box<super::sight::Sizing>),
    Sized(Box<super::sight::Measured>),
    Extent(f64, f64),
    /// What an attribute of a drawing is read and written through.
    Svg(Box<super::svg_values::Value>),
    Channel([Key; 2]),
    Port(super::ports::Port),
    /// Until when one that waited for the page to be idle may go on.
    Idle(f64),
    Url(Box<super::url::Address>),
    Params(super::url::Params),
    Rect([f64; 4]),
    Rects(Vec<[f64; 4]>),
    Media(String),
    /// A stylesheet or a part of one.
    Css(super::sheets::Part),
    /// `XPathEvaluator`, an expression it read, and an answer.
    Evaluator,
    Expression(Rc<px_dom::xpath::Expression>),
    Answer(Box<super::xpath::Answer>),
    /// `getComputedStyle`.
    Computed(NodeId, Option<super::Pseudo>),
    Headers(super::headers::Shared),
    Request(Box<super::fetch::Request>),
    Response(Box<super::fetch::Response>),
    Blob(Box<super::blob::Blob>),
    Form(Vec<super::form_data::Entry>),
    Xhr(Box<super::xhr::Xhr>),
    Feed(Box<super::feed::Feed>),
    Socket(Box<super::socket::Socket>),
    /// A `BroadcastChannel`, by its name.
    Broadcast(String),
    /// A `Notification`: its title, its text and its tag.
    Notice([String; 3]),
    /// A `StaticRange`, and a `CaretPosition`: nodes, and offsets as script counts them.
    Still([(NodeId, u32); 2]),
    Caret(NodeId, u32),
    /// A `Lock`.
    Lock {
        name: String,
        shared: bool,
    },
    /// A `Worker`, by the element that stands for it.
    Worker(NodeId),
    /// The other side of one, which is there for as long as it is.
    Upload,
    Reader(Box<super::blob::Reader>),
    /// A `TextDecoder`, and a `TextEncoder`.
    Reading(Box<super::blob::Reading>),
    Writing,
    Parser,
    Serializer,
    /// An entry of `performance`, one that waits for them, and what it is told.
    Timed(Rc<super::timing::Timed>),
    Watcher(Box<super::timing::Watcher>),
    Told(Vec<Rc<super::timing::Timed>>),
    /// A part of a stream, by its interface: what it is made of is in [`super::streams`].
    Flow(&'static str),
    /// How much a queuing strategy says there is to be.
    Strategy(f64),
    /// A `FontFace`.
    Face(Box<super::fonts::Face>),
    /// A `CryptoKey`.
    Secret(Box<super::subtle::Secret>),
    /// An `Animation`, and a `KeyframeEffect`.
    Playing(Box<super::play::Playing>),
    Effect(Box<super::play::Effect>),
    /// A `DOMMatrix`, and a `DOMPoint`.
    Matrix(Box<super::geometry::Matrix>),
    Point([f64; 4]),
    /// What a canvas is drawn on with ([`super::canvas`]).
    Path(Box<super::canvas::Track>),
    Gradient(Rc<RefCell<super::canvas::Gradient>>),
    Pattern(Rc<RefCell<super::canvas::Pattern>>),
    Pixels(super::canvas::Pixels),
    /// An `ImageBitmap`, until it is closed.
    Bitmap(Option<super::canvas::Bits>),
    /// A `DataTransfer`, the list of what is in it, and one of that.
    Transfer(Box<super::transfer::Transfer>),
    Carried(Key),
    Carries(super::transfer::Carries),
    /// A `FileList`.
    Files(super::transfer::Files),
    Lettering(Box<super::canvas::Lettering>),
    /// Something of `indexedDB`.
    Idb(Box<super::idb::Piece>),
}

impl Thing {
    pub fn interface(&self) -> Option<&'static str> {
        Some(match self {
            Thing::Event(e) => e.interface,
            Thing::Radios { .. } => "RadioNodeList",
            Thing::Signal { .. } => "AbortSignal",
            Thing::Media(_) => "MediaQueryList",
            Thing::Range(_) => "Range",
            Thing::Still(_) => "StaticRange",
            Thing::Feed(_) => "EventSource",
            Thing::Socket(_) => "WebSocket",
            Thing::Broadcast(_) => "BroadcastChannel",
            Thing::Worker(_) => "Worker",
            Thing::Effect(_) => "KeyframeEffect",
            Thing::Timed(t) => t.interface(),
            Thing::Attr { .. } => "Attr",
            Thing::Flow(name) | Thing::Single(name) => name,
            Thing::Permission(_) => "PermissionStatus",
            Thing::Notice(_) => "Notification",
            Thing::Blob(b) if b.file.is_some() => "File",
            Thing::Idb(p) => p.interface(),
            _ => return None,
        })
    }

    /// Whether script can have put something on it that must not get lost: what is told
    /// of events is, for as long as the page is.
    pub fn lasts(&self) -> bool {
        matches!(
            self,
            Thing::Target
                | Thing::Single(_)
                | Thing::Permission(_)
                | Thing::Notice(_)
                | Thing::Controller { .. }
                | Thing::Signal { .. }
                | Thing::Observer(..)
                | Thing::Crossing(_)
                | Thing::Sizing(_)
                | Thing::Port(_)
                | Thing::Media(_)
                | Thing::Watcher(_)
                | Thing::Face(_)
                | Thing::Playing(_)
                | Thing::Transfer(_)
        )
    }
}

/// The script values a value is or holds.
pub(crate) fn value_held(v: &rt::ScriptValue, held: &mut dyn FnMut(u64)) {
    if let rt::ScriptValue::Object(o) = v {
        held(o.0);
    }
}

#[derive(Default)]
pub(crate) struct Things {
    slots: Vec<(NonZeroU32, Option<Thing>)>,
    free: Vec<usize>,
}

impl Things {
    /// The function that an observer tells.
    pub fn callback_of(&self, observer: Key) -> Option<u64> {
        Some(match self.get(observer)? {
            Thing::Observer(callback, _) => *callback,
            Thing::Crossing(c) => c.callback,
            Thing::Sizing(s) => s.callback,
            _ => return None,
        })
    }

    pub fn add(&mut self, thing: Thing) -> Key {
        let at = match self.free.pop() {
            Some(at) => at,
            None => {
                self.slots.push((NonZeroU32::MIN, None));
                self.slots.len() - 1
            }
        };
        let generation = match self.slots.get_mut(at) {
            Some(slot) => {
                slot.1 = Some(thing);
                slot.0
            }
            None => NonZeroU32::MIN,
        };
        // Beyond what a number can say a thing is not found again, and a script that made
        // that many has other trouble.
        let number = u32::try_from(at).unwrap_or(NUMBER).min(NUMBER);
        (((Kind::Thing as u32) << NUMBER_BITS) | number, generation)
    }

    fn slot(&self, key: Key) -> Option<usize> {
        if Kind::of(key.0) != Some(Kind::Thing) {
            return None;
        }
        usize::try_from(key.0 & NUMBER).ok()
    }

    pub fn get(&self, key: Key) -> Option<&Thing> {
        let slot = self.slots.get(self.slot(key)?)?;
        slot.1.as_ref().filter(|_| slot.0 == key.1)
    }

    pub fn get_mut(&mut self, key: Key) -> Option<&mut Thing> {
        let at = self.slot(key)?;
        let slot = self.slots.get_mut(at)?;
        if slot.0 != key.1 {
            return None;
        }
        slot.1.as_mut()
    }

    pub fn remove(&mut self, key: Key) -> Option<Thing> {
        self.get(key)?;
        let at = self.slot(key)?;
        let slot = self.slots.get_mut(at)?;
        let thing = slot.1.take();
        // One that has had every generation is not used again.
        if let Some(next) = slot.0.checked_add(1) {
            slot.0 = next;
            self.free.push(at);
        }
        thing
    }

    pub fn all(&self) -> impl Iterator<Item = &Thing> {
        self.slots.iter().filter_map(|s| s.1.as_ref())
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        for thing in self.slots.iter().filter_map(|s| s.1.as_ref()) {
            match thing {
                Thing::Event(e) => e.members.iter().for_each(|m| value_held(&m.1, held)),
                Thing::Signal { reason, .. } => value_held(reason, held),
                Thing::Iterator(i) => i.filter.iter().for_each(|f| held(*f)),
                Thing::Walker(w) => w.filter.iter().for_each(|f| held(*f)),
                Thing::Observer(callback, _) => held(*callback),
                Thing::Crossing(c) => held(c.callback),
                Thing::Sizing(s) => held(s.callback),
                Thing::Port(p) => p.held(held),
                Thing::Request(r) => r.body.stream.iter().for_each(|id| held(*id)),
                Thing::Response(r) => r.body.stream.iter().for_each(|id| held(*id)),
                Thing::Timed(t) => t.held(held),
                Thing::Watcher(w) => w.held(held),
                Thing::Playing(p) => p.held(held),
                Thing::Told(all) => all.iter().for_each(|t| t.held(held)),
                Thing::Xhr(x) => x.shown.iter().for_each(|id| held(*id)),
                Thing::Pixels(p) => held(p.data),
                Thing::Idb(p) => p.held(held),
                _ => {}
            }
        }
    }

    pub fn each_iterator(&mut self, mut f: impl FnMut(&mut super::walk::Iterator)) {
        for slot in &mut self.slots {
            if let Some(Thing::Iterator(i)) = &mut slot.1 {
                f(i);
            }
        }
    }
}
