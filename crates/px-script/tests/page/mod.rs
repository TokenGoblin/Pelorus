//! A page for tests of its scripts. Selectors, styles and boxes are its process's: here a
//! few simple selectors stand in for them, and `px-page` tests the real ones.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use px_dom::form::{Flaw, Sent};
use px_dom::{Arena, NodeId};
use px_script::canvas::{Bits, Drawing, Easel, Ink, Measured, Outline, Step, What, Words};
use px_script::{
    Boxed, Edit, Held, Holds, Host, HostOptions, Outcome, Outside, Pace, PageOptions, Pseudo,
    SheetOf, SheetText, Sight, Stride, Wants,
};

/// The pictures that were made, as far as anybody holds them.
type Made = Rc<RefCell<Vec<std::rc::Weak<Vec<u8>>>>>;

pub struct Around {
    arena: Rc<RefCell<Arena>>,
    focused: Option<NodeId>,
    held: HashMap<(NodeId, Holds), Held>,
    /// The canvases: how large each is, and what is drawn on it.
    boards: HashMap<NodeId, (u32, u32)>,
    drawn: Rc<RefCell<Vec<String>>>,
    pictures: Made,
    /// The pages that were put into frames of it.
    inner: Rc<RefCell<Vec<Page>>>,
}

fn simple(arena: &Arena, id: NodeId, one: &str) -> bool {
    match one {
        ":modal" => return arena.raised(id) == Some(px_dom::top::Top::Modal),
        ":popover-open" => return arena.raised(id) == Some(px_dom::top::Top::Popover),
        _ => {}
    }
    let Some(node) = arena.get(id).filter(|n| n.is_element()) else {
        return false;
    };
    if let Some(i) = one.strip_prefix('#') {
        return node.attribute("id") == Some(i);
    }
    if let Some(c) = one.strip_prefix('.') {
        let class = node.attribute("class").unwrap_or_default();
        return class.split(' ').any(|x| x == c);
    }
    one == "*" || node.element_name().is_some_and(|n| *n.local == *one)
}

thread_local! {
    /// What a page gets for chance goes on from here, or is always the same with nothing.
    pub static CHANCE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Canvases with nothing to be seen on them: what is drawn is written down.
impl Easel for Around {
    fn new_board(&mut self, node: NodeId, size: (u32, u32), opaque: bool) {
        self.boards.insert(node, size);
        let line = format!(
            "new {}x{}{}",
            size.0,
            size.1,
            if opaque { " solid" } else { "" }
        );
        self.drawn.borrow_mut().push(line);
    }
    fn drop_board(&mut self, node: NodeId) {
        self.drawn.borrow_mut().push("drop".to_owned());
        self.boards.remove(&node);
    }
    fn draw(&mut self, _: NodeId, d: &Drawing) {
        self.drawn.borrow_mut().push(said(d));
    }
    fn redrawn(&mut self) {}
    fn read_board(&mut self, _: NodeId, _: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>> {
        Some(vec![7; size.0 as usize * size.1 as usize * 4])
    }
    fn write_board(
        &mut self,
        _: NodeId,
        at: (i32, i32),
        width: u32,
        pixels: &[u8],
        part: [u32; 4],
    ) {
        let n = pixels.len();
        let line = format!("put {n} bytes at {at:?} in rows of {width}, {part:?}");
        self.drawn.borrow_mut().push(line);
    }
    fn board_file(&mut self, _: NodeId, size: (u32, u32), jpeg: Option<u8>) -> Option<Vec<u8>> {
        let file = jpeg.map_or("PNG".to_owned(), |q| format!("JPG{q}"));
        (size.0 * size.1 > 0).then(|| file.into_bytes())
    }
    /// A file whose first two bytes say how large it is.
    fn decode(&mut self, file: &[u8]) -> Option<Bits> {
        let [w, h, ..] = file else { return None };
        self.bits_with((u32::from(*w), u32::from(*h)), Vec::new())
    }
    fn bits_with(&mut self, size: (u32, u32), pixels: Vec<u8>) -> Option<Bits> {
        let of = Rc::new(pixels);
        self.pictures.borrow_mut().push(Rc::downgrade(&of));
        Some(Bits {
            size,
            clean: true,
            of,
        })
    }
    fn pixels(&mut self, of: &Bits) -> Option<Vec<u8>> {
        of.of.downcast_ref::<Vec<u8>>().cloned()
    }
    fn drawn(&mut self, size: (u32, u32), drawing: &Drawing) -> Option<Bits> {
        let line = format!("{size:?}: {}", said(drawing));
        self.drawn.borrow_mut().push(line);
        self.bits_with(size, vec![7; (size.0 * size.1 * 4) as usize])
    }
    /// A picture is of another site when its address says so.
    fn bits(&mut self, node: NodeId) -> Option<Bits> {
        let arena = self.arena.borrow();
        let clean = arena
            .attribute(node, "src")
            .is_none_or(|s| !s.contains("//"));
        Some(Bits {
            size: self.boards.get(&node).copied().unwrap_or((40, 20)),
            clean,
            of: Rc::new(()),
        })
    }
    fn holds(&mut self, o: &Outline, at: (f64, f64)) -> bool {
        o.steps.contains(&Step::Move(at))
    }
    fn measure(&mut self, words: &Words) -> Measured {
        let width = words.text.chars().count() as f64 * 10.;
        Measured {
            width,
            ascent: 8.,
            descent: 2.,
            ink: [-1., 7., width - 1., 1.],
            size: 10.,
        }
    }
    fn color(&mut self, text: &str) -> Option<[u8; 4]> {
        Some(match text {
            "red" => [255, 0, 0, 255],
            "#00f" => [0, 0, 255, 255],
            "thin" => [0, 0, 0, 51],
            _ => return None,
        })
    }
    fn svg_path(&mut self, text: &str) -> Vec<Step> {
        if text == "M1 2" {
            return vec![Step::Move((1., 2.))];
        }
        Vec::new()
    }
}

fn said(d: &Drawing) -> String {
    let what = match &d.what {
        What::Shape(o) => {
            let pen = o.pen.as_ref().map(|p| format!(" pen {}", p.width));
            format!("{}{}", steps(o), pen.unwrap_or_default())
        }
        What::Clear(o) => format!("clear {}", steps(o)),
        What::Words { words, at, .. } => {
            format!(
                "words {:?} in {} at {},{}",
                words.text, words.font, at.0, at.1
            )
        }
        What::Picture { from, to, .. } => format!("picture {from:?} {to:?}"),
    };
    let ink = match &d.ink {
        Ink::Color(c) => format!("{c:?}"),
        Ink::Tile { .. } => "tile".to_owned(),
        other => format!("{other:?}"),
    };
    format!("{what} with {ink} {} {}", d.alpha, d.op)
}

fn steps(o: &Outline) -> String {
    let [a, b, c, d, e, f] = o.matrix;
    let to = |(x, y): (f64, f64)| {
        let at = (a * x + c * y + e, b * x + d * y + f);
        format!("{},{}", at.0.round(), at.1.round())
    };
    let one = |s: &Step| match *s {
        Step::Move(p) => format!("M{}", to(p)),
        Step::Line(p) => format!("L{}", to(p)),
        Step::Curve(_, _, p) => format!("C{}", to(p)),
        Step::Close => "Z".to_owned(),
    };
    let all: Vec<String> = o.steps.iter().map(one).collect();
    all.join(" ")
}

impl Outside for Around {
    fn worker_at(&mut self, _: &str) -> Option<String> {
        None
    }

    fn blank(
        &mut self,
        frame: NodeId,
        around: Vec<Option<u32>>,
        may: bool,
    ) -> Option<px_script::Blank> {
        let early = self.arena.borrow().attribute(frame, "src").is_some();
        if early && !may {
            return None;
        }
        let mut page = Page::within(
            "",
            Some(px_script::Within {
                name: String::new(),
                depth: around.len() as u8,
                safe: true,
            }),
        );
        page.host.is_within(around, None);
        page.host.is_blank(false);
        let number = page.host.number();
        self.inner.borrow_mut().push(page);
        Some(px_script::Blank {
            number,
            told: true,
            early,
        })
    }

    fn select(&mut self, root: NodeId, selector: &str, first: bool) -> Option<Vec<NodeId>> {
        if selector.is_empty() || selector.contains(['[', '!']) {
            return None;
        }
        let arena = self.arena.borrow();
        let all = arena.descendants(root).filter(|n| *n != root);
        let found = all.filter(|n| selector.split(',').any(|s| simple(&arena, *n, s.trim())));
        Some(found.take(if first { 1 } else { usize::MAX }).collect())
    }
    fn matches(&mut self, node: NodeId, selector: &str) -> Option<bool> {
        if selector.contains(['[', '!']) {
            return None;
        }
        Some(simple(&self.arena.borrow(), node, selector))
    }
    /// Nothing is laid out here: by letters, in one text.
    fn beyond(
        &mut self,
        _: Option<NodeId>,
        (node, at): (NodeId, usize),
        by: Stride,
        back: bool,
    ) -> Option<(NodeId, usize)> {
        let long = self
            .arena
            .borrow()
            .get(node)?
            .text()?
            .encode_utf16()
            .count();
        let to = if back { at.checked_sub(1)? } else { at + 1 };
        (by == Stride::Letter && to <= long).then_some((node, to))
    }
    fn changed(&mut self) {}
    fn style(&mut self, text: &str) -> Vec<(String, String, bool)> {
        let all = text.split(';').filter_map(|d| d.split_once(':'));
        all.map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned(), false))
            .collect()
    }
    fn style_value(&mut self, text: &str, property: &str) -> (String, bool) {
        let found = self.style(text).into_iter().find(|d| d.0 == property);
        (found.map(|d| d.1).unwrap_or_default(), false)
    }
    fn style_tidy(&mut self, text: &str) -> String {
        let all = self.style(text).into_iter();
        all.map(|d| format!("{}: {};", d.0, d.1))
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn style_with(&mut self, text: &str, name: &str, value: &str, _: bool) -> Option<String> {
        if value == "nonsense" {
            return None;
        }
        let mut all = self.style(text);
        all.retain(|d| d.0 != name);
        all.push((name.to_owned(), value.to_owned(), false));
        Some(all.iter().map(|d| format!("{}: {};", d.0, d.1)).collect())
    }
    fn style_without(&mut self, text: &str, property: &str) -> String {
        let mut all = self.style(text);
        all.retain(|d| d.0 != property);
        all.iter().map(|d| format!("{}: {};", d.0, d.1)).collect()
    }
    fn descriptors(&mut self, text: &str) -> Vec<(String, String, bool)> {
        self.style(text)
    }
    fn rules(&mut self, _: &str, _: &str) -> Vec<px_dom::rule::Rule> {
        Vec::new()
    }
    fn media_queries(&mut self, _: &str) -> Vec<String> {
        Vec::new()
    }
    fn sheet(&mut self, _: NodeId) -> Option<SheetText> {
        None
    }
    fn sheets_in(&mut self, _: NodeId) -> Vec<NodeId> {
        Vec::new()
    }
    fn edit_sheet(&mut self, _: SheetOf, _: Edit) {}
    fn adopt(&mut self, _: NodeId, _: Vec<u32>) {}
    fn properties(&mut self) -> Vec<String> {
        vec!["color".to_owned(), "background-color".to_owned()]
    }
    fn computed(&mut self, _: NodeId, _: Option<Pseudo>, property: &str) -> String {
        if property == "display" { "block" } else { "" }.to_owned()
    }
    fn is_displayed(&mut self, _: NodeId) -> bool {
        true
    }
    fn overflow(&mut self, _: NodeId) -> Option<[(f64, f64); 2]> {
        None
    }
    fn boxed(&mut self, _: NodeId) -> Option<Boxed> {
        Some(Boxed {
            border: [10.0, 20.0, 300.0, 40.0],
            placed: [10.0, 20.0, 300.0, 40.0],
            ..Boxed::default()
        })
    }
    fn cut_by(&mut self, _: NodeId) -> Vec<(NodeId, (bool, bool))> {
        Vec::new()
    }
    fn all_at_point(&mut self, x: f64, y: f64) -> Vec<NodeId> {
        self.at_point(x, y).into_iter().collect()
    }

    fn at_point(&mut self, _: f64, _: f64) -> Option<NodeId> {
        None
    }
    fn sight(&mut self) -> Sight {
        Sight {
            width: 800.0,
            height: 600.0,
            scrolled: (0.0, 0.0),
        }
    }
    fn scroll(&mut self, _: Option<NodeId>, _: f64, _: f64, _: Pace) {}
    fn scroll_to_show(&mut self, _: NodeId, _: [px_script::Stand; 2], _: Pace) {}
    fn media(&mut self, query: &str) -> bool {
        query == "screen"
    }
    fn picture_address(&mut self, _: NodeId) -> Option<String> {
        None
    }

    fn picture(&mut self, _: NodeId) -> Option<(u32, u32)> {
        None
    }
    fn held(&mut self, node: NodeId, what: Holds) -> Option<Held> {
        self.held.get(&(node, what)).cloned()
    }
    fn hold(&mut self, node: NodeId, held: Held) {
        let what = match held {
            Held::Text(_) => Holds::Text,
            Held::On(_) => Holds::On,
            Held::Chosen(_) => Holds::Chosen,
            Held::Selected(..) => Holds::Selected,
            Held::Wrong(_) => Holds::Wrong,
            Held::Files(_) => Holds::Files,
        };
        self.held.insert((node, what), held);
    }
    /// Only what script says is wrong with it.
    fn flaws(&mut self, node: NodeId, _: bool) -> Option<(Vec<Flaw>, String)> {
        Some(match self.held.get(&(node, Holds::Wrong)) {
            Some(Held::Wrong(text)) if !text.is_empty() => (vec![Flaw::Said], text.clone()),
            _ => (Vec::new(), String::new()),
        })
    }
    fn unready(&mut self, _: NodeId, _: Option<NodeId>) -> Vec<NodeId> {
        Vec::new()
    }
    fn complain(&mut self, _: NodeId) {}
    fn play(&mut self, _: Vec<px_script::Animated>) {}
    fn supports(&mut self, condition: &str) -> bool {
        condition == "(display: grid)" || condition.contains("cubic-bezier(")
    }
    fn reset(&mut self, _: NodeId) {}
    fn focused(&mut self) -> Option<NodeId> {
        self.focused
    }
    fn focus(&mut self, node: Option<NodeId>, _: px_script::Keyboard) -> bool {
        self.focused = node;
        true
    }
    fn entries(&mut self, form: NodeId, _: Option<NodeId>) -> Vec<(String, Sent)> {
        let arena = self.arena.borrow();
        let get = |n: NodeId, a: &str| arena.attribute(n, a).map(str::to_owned);
        let all = arena.descendants(form);
        all.filter_map(|n| {
            Some((
                get(n, "name")?,
                get(n, "value").map_or(Sent::File(None), Sent::Text),
            ))
        })
        .collect()
    }
    fn made(&mut self, _: String, _: Option<(String, std::sync::Arc<[u8]>)>) {}

    fn random(&mut self, bytes: &mut [u8]) -> bool {
        // Not at all: a test has to know what comes.
        CHANCE.with(|at| match at.get() {
            0 => bytes.fill(0xAB),
            mut n => {
                for b in bytes {
                    n = n.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                    *b = (n >> 56) as u8;
                }
                at.set(n);
            }
        });
        true
    }
    fn fetch_now(&mut self, _: px_script::Asked) -> Option<px_script::Answer> {
        None
    }

    fn ask_reader(&mut self, wants: Wants, text: &str, given: &str) -> Option<String> {
        self.drawn.borrow_mut().push(format!("{wants:?}: {text}"));
        text.starts_with("Yes").then(|| format!("{given}!"))
    }
    fn cookies(&mut self) -> String {
        "a=1".to_owned()
    }
    fn set_cookie(&mut self, _: &str) {}
    fn names(&mut self) -> (String, String) {
        ("Mozilla/5.0 (test)".to_owned(), "en-US".to_owned())
    }
    fn allows_script(&mut self, _: NodeId, _: &str) -> bool {
        true
    }
    fn allows_handler(&mut self, _: &str) -> bool {
        true
    }
}

pub struct Page {
    pub host: Host,
    pub arena: Rc<RefCell<Arena>>,
    pub drawn: Rc<RefCell<Vec<String>>>,
    pub pictures: Made,
    pub inner: Rc<RefCell<Vec<Page>>>,
}

#[cfg(test)]
impl Page {
    pub fn new(html: &str) -> Page {
        Page::within(html, None)
    }

    pub fn within(html: &str, within: Option<px_script::Within>) -> Page {
        let inner = Rc::default();
        let arena = Rc::new(RefCell::new(px_dom::parse(html).arena));
        let pictures = Made::default();
        let drawn = Rc::default();
        let mut host = Host::with_options(HostOptions::new(1)).expect("a host");
        let outside = Around {
            arena: Rc::clone(&arena),
            focused: None,
            held: HashMap::new(),
            boards: HashMap::new(),
            drawn: Rc::clone(&drawn),
            pictures: Rc::clone(&pictures),
            inner: Rc::clone(&inner),
        };
        host.open(PageOptions {
            is_worker: false,
            arena: Rc::clone(&arena),
            outside: Box::new(outside),
            address: "https://example.com/dir/page?q=1#top".to_owned(),
            origin: Some("https://example.com".to_owned()),
            base: None,
            within,
            opened: None,
            referrer: String::new(),
            charset: "UTF-8",
            quirks: false,
            stores: Some(px_script::Stores::default()),
        })
        .expect("a page");
        Page {
            host,
            arena,
            drawn,
            pictures,
            inner,
        }
    }

    pub fn run(&mut self, js: &str) -> String {
        match self.host.eval(js) {
            Outcome::Value(v) => v,
            Outcome::Error(e) => format!("threw {e}"),
            Outcome::Terminated(r) => format!("ended {r:?}"),
        }
    }

    pub fn body(&self) -> String {
        let arena = self.arena.borrow();
        let mut all = arena.descendants(arena.document());
        let body = all.find(|n| arena.get(*n).is_some_and(|n| n.is_html("body")));
        px_dom::html_of(&arena, body.expect("a body"))
    }

    pub fn find(&self, id: &str) -> NodeId {
        let arena = self.arena.borrow();
        arena
            .descendants(arena.document())
            .find(|n| arena.attribute(*n, "id") == Some(id))
            .expect("the element")
    }
}
