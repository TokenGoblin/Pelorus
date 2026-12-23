//! The document as script sees it. Selectors, styles and boxes are the page's: here a few
//! simple selectors stand in for them, and `px-page` tests the real ones.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use px_dom::{Arena, NodeId};
use px_script::{
    Ask, Boxed, Fired, Held, Holds, Host, HostOptions, Outcome, Outside, PageOptions, Sight, Step,
    Target,
};

struct Around {
    arena: Rc<RefCell<Arena>>,
    focused: Option<NodeId>,
    held: HashMap<(NodeId, Holds), Held>,
}

fn simple(arena: &Arena, id: NodeId, one: &str) -> bool {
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

impl Outside for Around {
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
    fn properties(&mut self) -> Vec<String> {
        vec!["color".to_owned(), "background-color".to_owned()]
    }
    fn computed(&mut self, _: NodeId, property: &str) -> String {
        if property == "display" { "block" } else { "" }.to_owned()
    }
    fn boxed(&mut self, _: NodeId) -> Option<Boxed> {
        Some(Boxed {
            border: [10.0, 20.0, 300.0, 40.0],
            ..Boxed::default()
        })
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
    fn scroll(&mut self, _: Option<NodeId>, _: f64, _: f64) {}
    fn scroll_to_show(&mut self, _: NodeId) {}
    fn media(&mut self, query: &str) -> bool {
        query == "screen"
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
        };
        self.held.insert((node, what), held);
    }
    fn may_submit(&mut self, _: NodeId, _: Option<NodeId>) -> bool {
        true
    }
    fn reset(&mut self, _: NodeId) {}
    fn focused(&mut self) -> Option<NodeId> {
        self.focused
    }
    fn focus(&mut self, node: Option<NodeId>) -> bool {
        self.focused = node;
        true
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

struct Page {
    host: Host,
    arena: Rc<RefCell<Arena>>,
}

#[cfg(test)]
impl Page {
    fn new(html: &str) -> Page {
        let arena = Rc::new(RefCell::new(px_dom::parse(html).arena));
        let mut host = Host::with_options(HostOptions::new(1)).expect("a host");
        let outside = Around {
            arena: Rc::clone(&arena),
            focused: None,
            held: HashMap::new(),
        };
        host.open(PageOptions {
            arena: Rc::clone(&arena),
            outside: Box::new(outside),
            address: "https://example.com/dir/page?q=1#top".to_owned(),
            referrer: String::new(),
            charset: "UTF-8",
            quirks: false,
        })
        .expect("a page");
        Page { host, arena }
    }

    fn run(&mut self, js: &str) -> String {
        match self.host.eval(js) {
            Outcome::Value(v) => v,
            Outcome::Error(e) => format!("threw {e}"),
            Outcome::Terminated(r) => format!("ended {r:?}"),
        }
    }

    fn body(&self) -> String {
        let arena = self.arena.borrow();
        let mut all = arena.descendants(arena.document());
        let body = all.find(|n| arena.get(*n).is_some_and(|n| n.is_html("body")));
        px_dom::html_of(&arena, body.expect("a body"))
    }

    fn find(&self, id: &str) -> NodeId {
        let arena = self.arena.borrow();
        arena
            .descendants(arena.document())
            .find(|n| arena.attribute(*n, "id") == Some(id))
            .expect("the element")
    }
}

/// Run a script on some markup, and expect what it comes to.
#[track_caller]
fn check(html: &str, js: &str, expected: &str) {
    assert_eq!(Page::new(html).run(js), expected, "{js}");
}

/// Run a script, and expect what is in the body then.
#[track_caller]
fn leaves(html: &str, js: &str, expected: &str) {
    let mut p = Page::new(html);
    let said = p.run(js);
    assert!(!said.starts_with("threw"), "{js}: {said}");
    assert_eq!(p.body(), expected, "{js}");
}

#[test]
fn the_window_is_the_global_object() {
    let html = "<title> A  page </title><p id=x>one</p>";
    check(html, "window === globalThis && self === window", "true");
    check(html, "document === window.document", "true");
    check(html, "document.title", "A page");
    check(html, "String(window)", "[object Window]");
    check(html, "String(document.body)", "[object HTMLBodyElement]");
    check(
        html,
        "document.body instanceof HTMLElement && document.body instanceof Node",
        "true",
    );
    check(
        html,
        "document.getElementById('x') === document.querySelector('#x')",
        "true",
    );
    check(
        html,
        "Object.getPrototypeOf(window) === Window.prototype",
        "true",
    );
    check(
        html,
        "document.nodeType + ' ' + document.nodeName",
        "9 #document",
    );
    check(
        html,
        "new HTMLElement",
        "threw TypeError: illegal constructor",
    );
    check(
        html,
        "document.body.style.color = 'red'; document.body.getAttribute('style')",
        "color: red;",
    );
}

#[test]
fn nodes_go_in_out_and_elsewhere() {
    leaves(
        "<p>a</p>",
        "let b = document.createElement('B'); b.append('x', 'y'); document.body.append(b)",
        "<p>a</p><b>xy</b>",
    );
    leaves(
        "<p>a</p><i>b</i>",
        "document.body.insertBefore(document.body.lastChild, document.body.firstChild)",
        "<i>b</i><p>a</p>",
    );
    leaves(
        "<p>a</p>",
        "document.querySelector('p').replaceWith('t')",
        "t",
    );
    leaves("<p>a</p>", "document.querySelector('p').remove()", "");
    leaves(
        "<p>a</p>",
        "document.querySelector('p').textContent = '<b>'",
        "<p>&lt;b&gt;</p>",
    );
    leaves(
        "<p>a</p>",
        "document.querySelector('p').innerHTML = '<b>c</b><i>d'",
        "<p><b>c</b><i>d</i></p>",
    );
    leaves(
        "<p>a</p>",
        "document.querySelector('p').insertAdjacentHTML('afterend', '<u>z</u>')",
        "<p>a</p><u>z</u>",
    );
    leaves(
        "<ul><li>1</ul>",
        "let u = document.querySelector('ul'); u.append(u.firstChild.cloneNode(true))",
        "<ul><li>1</li><li>1</li></ul>",
    );
    leaves(
        "<p>a</p>",
        "let f = document.createDocumentFragment(); f.append(document.createElement('hr'), 'q'); document.body.prepend(f)",
        "<hr>q<p>a</p>",
    );
    let html = "<p id=x>a</p>";
    check(
        html,
        "try { x.appendChild(document.body) } catch (e) { e.name + e.code + (e instanceof DOMException) }",
        "HierarchyRequestError3true",
    );
    check(
        html,
        "try { x.removeChild(document.body) } catch (e) { e.name }",
        "NotFoundError",
    );
    check(
        html,
        "document.body.contains(x) + ' ' + x.contains(document.body)",
        "true false",
    );
    check(html, "x.compareDocumentPosition(document.body)", "10");
    check(
        html,
        "x.parentNode === document.body && x.isConnected",
        "true",
    );
}

#[test]
fn a_wrapper_is_the_same_as_long_as_the_node_is() {
    let html = "<p id=x>a</p>";
    check(html, "x.mine = 7; document.getElementById('x').mine", "7");
    check(
        html,
        "x.childNodes === x.childNodes && x.classList === x.classList",
        "true",
    );
    let mut p = Page::new(html);
    p.run("x.mine = 7");
    p.run("for (let i = 0; i < 5000; i++) { new Event('x'); document.createRange() }");
    assert_eq!(p.run("x.mine"), "7");
}

#[test]
fn attributes_say_and_mirror() {
    let html = "<a id=x class='a b' href='../y' data-one-two=3>t</a><input id=i maxlength=5>";
    check(html, "x.href", "https://example.com/y");
    check(html, "x.pathname + x.host + x.search", "/yexample.com");
    check(
        html,
        "x.pathname = '/z'; x.getAttribute('href')",
        "https://example.com/z",
    );
    check(html, "x.classList.add('c', 'a'); x.className", "a b c");
    check(
        html,
        "x.classList.toggle('a') + x.className + x.classList.contains('b')",
        "falsebtrue",
    );
    check(
        html,
        "try { x.classList.add('a b') } catch (e) { e.name }",
        "InvalidCharacterError",
    );
    check(html, "x.dataset.oneTwo + Object.keys(x.dataset)", "3oneTwo");
    check(
        html,
        "x.dataset.fooBar = 1; x.getAttribute('data-foo-bar')",
        "1",
    );
    check(
        html,
        "delete x.dataset.oneTwo; x.hasAttribute('data-one-two')",
        "false",
    );
    check(
        html,
        "x.id = 'n'; x === undefined",
        "threw ReferenceError: x is not defined",
    );
    check(html, "i.maxLength + ' ' + i.disabled", "5 false");
    check(
        html,
        "i.disabled = true; i.outerHTML",
        "<input id=\"i\" maxlength=\"5\" disabled=\"\">",
    );
    check(
        html,
        "x.setAttribute('TITLE', 'q'); x.title + x.attributes.length",
        "q5",
    );
    check(
        html,
        "x.attributes.getNamedItem('class').value + x.attributes[0].name",
        "a bid",
    );
    check(
        html,
        "let a = x.getAttributeNode('id'); x.removeAttribute('id'); a.value + a.ownerElement",
        "xnull",
    );
}

#[test]
fn lists_are_live_or_not() {
    let html = "<ul><li>1<li>2</ul>";
    check(
        html,
        "let l = document.getElementsByTagName('li'); l[0].after(document.createElement('li')); l.length",
        "3",
    );
    check(
        html,
        "let l = document.querySelectorAll('li'); l[0].remove(); l.length",
        "2",
    );
    check(
        html,
        "[...document.querySelectorAll('li')].map(l => l.textContent).join()",
        "1,2",
    );
    check(
        html,
        "let s = ''; document.querySelectorAll('li').forEach((l, i) => s += i + l.textContent); s",
        "0112",
    );
    check(
        html,
        "document.querySelector('ul').children.length + 'length' in {} ? 1 : document.querySelector('ul').children.item(1).textContent",
        "2",
    );
    check(
        html,
        "try { document.querySelector('[') } catch (e) { e.name }",
        "SyntaxError",
    );
    check(
        "<img name=pic><form name=f></form>",
        "document.images.pic === document.images[0]",
        "true",
    );
}

#[test]
fn events_go_down_and_up() {
    let html = "<div id=a><p id=b>t</p></div>";
    let js = "let s = []; \
        for (let [n, t] of [['w', window], ['d', document], ['a', a], ['b', b]]) { \
          t.addEventListener('x', e => s.push(n + e.eventPhase), true); \
          t.addEventListener('x', e => s.push(n + e.eventPhase)); } \
        b.dispatchEvent(new Event('x', {bubbles: true})); s.join(' ')";
    check(html, js, "w1 d1 a1 b2 b2 a3 d3 w3");
    check(
        html,
        "let n = 0; b.addEventListener('x', () => n++, {once: true}); b.dispatchEvent(new Event('x')); b.dispatchEvent(new Event('x')); n",
        "1",
    );
    check(
        html,
        "let n = 0; let f = () => n++; b.addEventListener('x', f); b.addEventListener('x', f); b.dispatchEvent(new Event('x')); b.removeEventListener('x', f); b.dispatchEvent(new Event('x')); n",
        "1",
    );
    check(
        html,
        "b.addEventListener('x', e => e.preventDefault()); b.dispatchEvent(new Event('x')) + ' ' + b.dispatchEvent(new Event('x', {cancelable: true}))",
        "true false",
    );
    check(
        html,
        "let s = ''; a.addEventListener('x', () => s += 'a'); b.addEventListener('x', e => { s += 'b'; e.stopPropagation() }); b.dispatchEvent(new Event('x', {bubbles: true})); s",
        "b",
    );
    check(
        html,
        "let s; b.addEventListener('x', {handleEvent(e) { s = this.k + e.type }, k: 1}); b.dispatchEvent(new CustomEvent('x', {detail: 5})); s",
        "1x",
    );
    check(
        html,
        "let d; b.addEventListener('x', e => d = e.detail.v + '' + (e.target === b)); b.dispatchEvent(new CustomEvent('x', {detail: {v: 5}})); d",
        "5true",
    );
    check(
        html,
        "let c = new AbortController, n = 0; b.addEventListener('x', () => n++, {signal: c.signal}); c.abort(); b.dispatchEvent(new Event('x')); n + c.signal.reason.name",
        "0AbortError",
    );
    check(
        html,
        "let e = new MouseEvent('click', {clientX: 5, ctrlKey: true}); e.clientX + ' ' + e.ctrlKey + ' ' + e.getModifierState('Control') + ' ' + (e instanceof UIEvent)",
        "5 true true true",
    );
    check(
        html,
        "let t = new EventTarget, n = 0; t.addEventListener('q', () => n++); t.dispatchEvent(new Event('q')); n",
        "1",
    );
}

#[test]
fn handler_attributes_are_functions_of_the_page() {
    let html = "<form id=f><input name=n value=v><button type=button id=b onclick='window.s = this.id + event.type + n.value + (typeof getElementById)'></button></form>";
    check(html, "b.click(); s", "bclickvfunction");
    check(
        html,
        "b.onclick = () => { window.s = 2 }; b.click(); s",
        "2",
    );
    check(html, "b.onclick = null; window.s = 0; b.click(); s", "0");
    check(
        html,
        "b.setAttribute('onclick', 'window.s = 9'); b.click(); s",
        "9",
    );
    check("<body onload='window.k = 3'>", "window.onload(); k", "3");
    check(
        "<a id=a href=x onclick='return false'>t</a>",
        "let left; a.addEventListener('click', e => setTimeout(() => 0)); a.dispatchEvent(new MouseEvent('click', {cancelable: true}))",
        "false",
    );
}

#[test]
fn an_error_in_one_listener_is_reported_and_the_next_one_runs() {
    let mut p = Page::new("<p id=x>");
    let js = "let n = 0, m; window.onerror = (message) => { m = message; return true }; \
        x.addEventListener('q', () => { throw new TypeError('no') }); \
        x.addEventListener('q', () => n++); x.dispatchEvent(new Event('q')); n + m";
    assert_eq!(p.run(js), "1Uncaught TypeError: no");
    assert_eq!(p.host.uncaught_error_count(), 0, "the page dealt with it");
    p.run("window.onerror = null; x.dispatchEvent(new Event('q'))");
    assert_eq!(p.host.uncaught_error_count(), 1);
}

#[test]
fn a_click_of_the_persons_finds_what_it_does() {
    let mut p = Page::new("<a id=a href=/x><b id=b>t</b></a><input id=c type=checkbox>");
    let click = Fired::of("PointerEvent", "click");
    let (a, b, c) = (p.find("a"), p.find("b"), p.find("c"));
    assert_eq!(p.host.click(b, &click), Some(a));
    p.run("a.onclick = e => e.preventDefault()");
    assert_eq!(p.host.click(b, &click), None);
    p.run("var s = ''; c.onclick = () => s += c.checked; c.onchange = () => s += 'changed'");
    assert_eq!(p.host.click(c, &click), None);
    assert_eq!(p.run("s + c.checked"), "truechangedtrue");
    p.run("c.onclick = () => false");
    p.host.click(c, &click);
    assert_eq!(p.run("c.checked"), "true", "turned back");
}

#[test]
fn microtasks_run_between_listeners_of_the_browsers_events() {
    let mut p = Page::new("<p id=x>");
    p.run("var s = ''; for (let n of ['a', 'b']) x.addEventListener('q', () => { s += n; Promise.resolve().then(() => s += n.toUpperCase()) })");
    let x = p.find("x");
    p.host.fire(Target::Node(x), &Fired::plain("q"));
    assert_eq!(p.run("s"), "aAbB");
}

#[test]
fn observers_are_told_once_script_is_done() {
    let mut p = Page::new("<div id=x><p>1</p></div>");
    p.run(
        "var got = []; new MutationObserver((l, o) => { for (let r of l) got.push(r.type + r.target.nodeName + (r.attributeName ?? '') + (r.oldValue ?? '') + r.addedNodes.length + r.removedNodes.length) }) \
         .observe(x, {childList: true, attributes: true, subtree: true, attributeOldValue: true, characterData: true}); \
         x.append('t'); x.title = 'a'; x.title = 'b'; x.firstChild.firstChild.data = '2'; x.firstChild.remove(); var during = got.length",
    );
    assert_eq!(p.run("during"), "0");
    assert_eq!(
        p.run("got.join(' ')"),
        "childListDIV10 attributesDIVtitle00 attributesDIVtitlea00 characterData#text00 childListDIV01"
    );
}

#[test]
fn scripts_that_are_put_in_run_and_those_in_markup_do_not() {
    let mut p = Page::new("<div id=x></div>");
    p.run("var s = ''; let e = document.createElement('script'); e.textContent = 's += (document.currentScript === e)'; s += 'before'; x.append(e); s += 'after'");
    assert_eq!(p.run("s"), "beforetrueafter");
    p.run("x.innerHTML = '<script>s = 1</script>'");
    assert_eq!(p.run("s"), "beforetrueafter");
    p.run("let g = document.createElement('script'); g.src = 'a.js'; x.append(g)");
    let asks = p.host.take_asks();
    assert!(
        matches!(asks.as_slice(), [Ask::Script { address, ordered: false, .. }] if address == "https://example.com/dir/a.js"),
        "{asks:?}"
    );
}

#[test]
fn ranges_follow_the_text() {
    let html = "<p id=x>one <b id=b>two</b> three</p>";
    check(
        html,
        "let r = document.createRange(); r.setStart(x.firstChild, 2); r.setEnd(x.lastChild, 3); String(r)",
        "e two th",
    );
    check(
        html,
        "let r = document.createRange(); r.selectNodeContents(b); r.collapsed + ' ' + r.startContainer.id + r.endOffset",
        "false b1",
    );
    let taken = "let r = document.createRange(); r.setStart(x.firstChild, 2); r.setEnd(b.firstChild, 1); let f = r.extractContents(); let d = document.createElement('div'); d.append(f); d.innerHTML + '|' + x.innerHTML";
    check(
        html,
        taken,
        "e <b id=\"b\">t</b>|on<b id=\"b\">wo</b> three",
    );
    check(
        html,
        "let r = document.createRange(); r.setStart(x.firstChild, 3); x.firstChild.insertData(0, 'zz'); r.startOffset",
        "5",
    );
    check(
        "<p id=x>a\u{1F600}b</p>",
        "let r = document.createRange(); r.setStart(x.firstChild, 3); r.setEnd(x.firstChild, 4); String(r) + r.startOffset + x.firstChild.length",
        "b34",
    );
    check(
        html,
        "let r = document.createRange(); r.selectNode(b); r.surroundContents(document.createElement('i')); x.innerHTML",
        "one <i><b id=\"b\">two</b></i> three",
    );
    check(
        html,
        "document.createRange().createContextualFragment('<td>x').childNodes.length",
        "1",
    );
}

#[test]
fn walkers_walk() {
    let html = "<div id=x><p>1<b>2</b></p><i>3</i></div>";
    check(
        html,
        "let w = document.createTreeWalker(x, NodeFilter.SHOW_ELEMENT), s = ''; while (w.nextNode()) s += w.currentNode.localName; s",
        "pbi",
    );
    check(
        html,
        "let w = document.createTreeWalker(x, NodeFilter.SHOW_TEXT), s = ''; while (w.nextNode()) s += w.currentNode.data; s",
        "123",
    );
    check(
        html,
        "let w = document.createTreeWalker(x, 1, n => n.localName == 'p' ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT); w.nextNode().localName + w.nextNode()",
        "inull",
    );
    check(
        html,
        "let i = document.createNodeIterator(x, 1, {acceptNode: () => 1}), s = '', n; while (n = i.nextNode()) s += n.localName; s + i.previousNode().localName",
        "divpbii",
    );
    check(
        html,
        "let w = document.createTreeWalker(x); w.lastChild(); w.previousSibling().localName + w.firstChild().data + w.parentNode().localName",
        "p1p",
    );
}

#[test]
fn text_is_counted_as_script_counts_it() {
    let html = "<p id=x>a\u{1F600}b</p>";
    check(
        html,
        "x.firstChild.length + x.firstChild.substringData(3, 1)",
        "4b",
    );
    check(
        html,
        "x.firstChild.splitText(3); x.childNodes.length + x.lastChild.data",
        "2b",
    );
    check(
        html,
        "x.append('c', 'd'); x.normalize(); x.childNodes.length",
        "1",
    );
    check(
        html,
        "try { x.firstChild.deleteData(9, 1) } catch (e) { e.name }",
        "IndexSizeError",
    );
}

#[test]
fn addresses_come_apart_and_together() {
    let html = "";
    check(
        html,
        "let u = new URL('../b?x=1&y=2#z', 'https://e.org/a/c'); u.href + ' ' + u.searchParams.get('y')",
        "https://e.org/b?x=1&y=2#z 2",
    );
    check(
        html,
        "let u = new URL('https://e.org/'); u.searchParams.append('k', 'a b'); u.search = u.search + '&z=1'; u.href + u.searchParams.get('z')",
        "https://e.org/?k=a+b&z=11",
    );
    check(
        html,
        "try { new URL('nothing') } catch (e) { e instanceof TypeError }",
        "true",
    );
    check(
        html,
        "[...new URLSearchParams({a: 1, b: 2})].join('|') + new URLSearchParams([['c', 'd']])",
        "a,1|b,2c=d",
    );
    check(
        html,
        "URL.canParse('x:y') + JSON.stringify({u: new URL('https://e.org')})",
        "true{\"u\":\"https://e.org/\"}",
    );
    check(
        html,
        "location.pathname + location.hash + location",
        "/dir/page#tophttps://example.com/dir/page?q=1#top",
    );
    check(
        html,
        "document.URL === location.href && document.location === location",
        "true",
    );
}

#[test]
fn a_page_goes_places_by_asking() {
    let mut p = Page::new("");
    p.run("location.hash = 'next'");
    assert_eq!(
        p.run("location.href"),
        "https://example.com/dir/page?q=1#next"
    );
    p.run("history.pushState({n: 1}, '', '/other'); location = 'third'");
    assert_eq!(
        p.run("location.pathname + history.state.n + history.length"),
        "/other13"
    );
    assert_eq!(
        p.run("try { history.pushState(0, '', 'https://bad.example/') } catch (e) { e.name }"),
        "SecurityError"
    );
    let asks = p.host.take_asks();
    let [
        Ask::Moved { old: Some(_), .. },
        Ask::Moved {
            address, old: None, ..
        },
        Ask::Go { address: to, .. },
    ] = asks.as_slice()
    else {
        panic!("{asks:?}");
    };
    assert_eq!(address, "https://example.com/other");
    assert_eq!(to, "https://example.com/third");
}

#[test]
fn a_page_is_told_when_the_reader_comes_back_to_a_place_it_made() {
    let mut p = Page::new("<p>x");
    p.run(
        "var said = [];
         onpopstate = e => said.push('pop ' + JSON.stringify(e.state) + ' ' + location.hash);
         onhashchange = e => said.push('hash ' + e.newURL.split('#')[1]);
         history.pushState({n: 1}, '', '#one'); history.pushState({n: 2}, '', '#two')",
    );
    let asks = p.host.take_asks();
    let marks: Vec<u32> = asks
        .iter()
        .filter_map(|a| match a {
            Ask::Moved { mark, .. } => Some(*mark),
            _ => None,
        })
        .collect();
    let at = |h: &str| format!("https://example.com/dir/page?q=1{h}");
    p.host.travel(&at("#one"), marks.first().copied(), true);
    p.host.travel(&at("#three"), None, false);
    assert_eq!(
        p.run("said.join()"),
        "pop {\"n\":1} #one,hash one,hash three"
    );
    assert_eq!(p.run("String(history.state)"), "null");
}

#[test]
fn a_policy_may_keep_text_from_being_run() {
    let mut host = Host::with_options(HostOptions {
        compiles_text: false,
        ..HostOptions::new(1)
    })
    .expect("a host");
    let said = "try { eval('1') } catch (e) { e.name }";
    assert_eq!(host.eval(said), Outcome::Value("EvalError".to_owned()));
    let said = "try { new Function('1') } catch (e) { e.name }";
    assert_eq!(host.eval(said), Outcome::Value("EvalError".to_owned()));
}

#[test]
fn controls_hold_what_script_gives_them() {
    let html = "<form id=f><input id=t value=a><textarea id=ta>b</textarea><input id=r1 type=radio name=r value=1 checked><input id=r2 type=radio name=r value=2><select id=s><option>x<option value=q selected>y<optgroup><option>z</select></form>";
    check(
        html,
        "document.body.removeChild(f); t.value = 'n'; t.value + t.defaultValue + t.getAttribute('value')",
        "threw ReferenceError: t is not defined",
    );
    let out = "let e = f.elements, g = f; f.remove(); ";
    check(
        html,
        &format!("{out} e.t.value = 'n'; e.t.value + e.t.defaultValue"),
        "na",
    );
    check(
        html,
        &format!("{out} e.length + e.r.value + (e.r2.checked = true) + e.r.value + e.r1.checked"),
        "51true2false",
    );
    check(
        html,
        &format!(
            "{out} e.s.value + e.s.selectedIndex + e.s.options.length + (e.s.value = 'z') + e.s.selectedOptions[0].text"
        ),
        "q13zz",
    );
    check(
        html,
        &format!("{out} e.s.add(new Option('w', 'W')); e.s.lastChild.value + e.s.length"),
        "W4",
    );
    check(
        html,
        &format!("{out} e.ta.value + e.ta.textLength + g.t.id + g[0].id"),
        "b1tt",
    );
    check(
        "<label id=l for=i>n</label><input id=i>",
        "(l.control === i) + '' + i.labels.length",
        "true1",
    );
    check(
        "<input id=i type=number min=0 step=2 value=3>",
        "document.createElement('input').type",
        "text",
    );
}

#[test]
fn tables_are_built_by_their_members() {
    leaves(
        "<table id=t></table>",
        "let r = t.insertRow(); r.insertCell().textContent = 'a'; t.createTHead(); t.insertRow(0)",
        "<table id=\"t\"><thead></thead><tbody><tr></tr><tr><td>a</td></tr></tbody></table>",
    );
    check(
        "<table id=t><tr><td>a<td>b<tfoot><tr></table>",
        "t.rows.length + ' ' + t.rows[0].cells[1].cellIndex + t.rows[1].rowIndex",
        "2 11",
    );
}

#[test]
fn messages_frames_and_timers_run_as_tasks() {
    let mut p = Page::new("");
    p.run("var s = ''; onmessage = e => s += e.data.k + e.origin + (e.source === window); postMessage({k: 1}, '*'); requestAnimationFrame(t => s += typeof t); let c = requestAnimationFrame(() => s += 'no'); cancelAnimationFrame(c)");
    assert_eq!(p.host.take_asks(), [Ask::Message]);
    p.host.message();
    assert!(p.host.wants_frame());
    p.host.frame();
    assert!(!p.host.wants_frame());
    assert_eq!(p.run("s"), "1https://example.comtruenumber");
    p.run("AbortSignal.timeout(0).onabort = e => s = e.target.reason.name");
    while p.host.step() != Step::Idle {}
    assert_eq!(p.run("s"), "TimeoutError");
}

#[test]
fn other_documents_are_apart() {
    check(
        "<p id=x>",
        "let d = document.implementation.createHTMLDocument('t'); d.body.innerHTML = '<p id=x>q'; d.title + d.getElementById('x').textContent + (d.getElementById('x') === x) + d.defaultView",
        "tqfalsenull",
    );
    check(
        "",
        "new DOMParser().parseFromString('<title>a</title><b>c', 'text/html').querySelector('b').textContent",
        "c",
    );
    check(
        "",
        "let t = document.createElement('template'); t.innerHTML = '<li>1</li>'; t.childNodes.length + ' ' + t.content.firstChild.outerHTML",
        "0 <li>1</li>",
    );
    check(
        "<p id=x>",
        "new XMLSerializer().serializeToString(x)",
        "<p xmlns=\"http://www.w3.org/1999/xhtml\" id=\"x\"></p>",
    );
}

#[test]
fn boxes_and_styles_are_the_pages() {
    check(
        "<p id=x>",
        "let r = x.getBoundingClientRect(); [r.left, r.top, r.right, r.bottom, x.offsetWidth].join() + JSON.stringify(r).length",
        "10,20,310,60,30082",
    );
    check(
        "<p id=x>",
        "matchMedia('screen').matches + ' ' + innerWidth + ' ' + (getComputedStyle(x).display)",
        "true 800 block",
    );
    check(
        "<p id=x>",
        "x.style.backgroundColor = 'red'; x.style.color = 'nonsense'; x.style.cssText + x.style.length + ('color' in x.style)",
        "background-color: red;1true",
    );
    check("", "CSS.escape('1a b')", "\\31 a\\ b");
}

#[test]
fn a_page_that_is_gone_leaves_nothing() {
    for _ in 0..3 {
        let mut p = Page::new("<p id=x>");
        p.run("x.self = x; x.f = () => x; document.body.append(x)");
    }
}
