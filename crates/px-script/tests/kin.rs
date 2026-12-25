#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

//! Pages of one origin that reach into each other (ADR 093).

mod page;

use page::Page;
use px_script::Step;

fn check(js: &str, expected: &str) {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>");
    assert_eq!(p.run(js), expected, "{js}");
}

fn finish(p: &mut Page) {
    while p.host.step() == Step::Ran {}
}

#[test]
fn an_empty_frame_has_a_document() {
    check(
        "let d = f.contentDocument, w = f.contentWindow; \
         [d.nodeType, d.body.tagName, d === f.contentDocument, d === w.document, w === w.window, w === window, \
         d.defaultView === w, d.ownerDocument, d.body.ownerDocument === d, w.parent === window, w.top === window, \
         w.frameElement === f, window.frameElement, frames[0] === w, d instanceof Document, d instanceof w.Document, \
         w.Array === Array, w.location.href, f.contentWindow === w].join()",
        "9,BODY,true,true,true,false,true,,true,true,true,true,,true,false,true,false,https://example.com/dir/page?q=1#top,true",
    );
    check(
        "let e = f; e.remove(); e.contentDocument + '' + e.contentWindow",
        "nullnull",
    );
    check("f.src = 'x'; f.contentDocument + ''", "[object Document]");
}

#[test]
fn a_page_builds_what_is_in_its_frame() {
    // In the document of the frame, by the script of the page around it.
    check(
        "let d = f.contentDocument, b = d.createElement('button'); b.id = 'b'; b.className = 'one two'; \
         d.body.appendChild(b); b.textContent = 'Go'; let seen = []; \
         b.addEventListener('click', function(e) { seen.push(this === b, e.target === b, e.view === undefined, e instanceof d.defaultView.Event) }); \
         b.onclick = e => seen.push(e.type); b.click(); \
         [b.style.color = 'red', d.body.innerHTML, d.getElementById('b') === b, d.querySelector('.two') === b, b.isConnected, document.getElementById('b'), \
         b.classList.contains('one'), seen].join()",
        "red,<button id=\"b\" class=\"one two\" style=\"color: red;\">Go</button>,true,true,true,,true,true,true,false,true,click",
    );
}

#[test]
fn a_node_goes_from_one_page_to_the_other() {
    check(
        "let d = f.contentDocument, div = document.createElement('div'); div.innerHTML = '<b>1</b><i>2</i>'; \
         let b = div.firstChild, list = b.classList, n = 0; b.mine = 5; b.addEventListener('ping', () => n++); b.onclick = () => n += 10; \
         x.append(div); let was = d.body.appendChild(div); \
         b.dispatchEvent(new Event('ping')); b.dispatchEvent(new d.defaultView.Event('ping')); b.click(); list.add('later'); b.id = 'b'; \
         [was === div, div.ownerDocument === d, d.body.firstChild.firstChild === b, b.mine, n, x.childNodes.length, \
         d.body.innerHTML, d.getElementById('b') === b, b.parentNode === div, b.nextSibling.textContent].join('|')",
        "true|true|true|5|12|0|<div><b class=\"later\" id=\"b\">1</b><i>2</i></div>|true|true|2",
    );
    // And back, with what it has in it that nobody had an object of.
    check(
        "let d = f.contentDocument; d.body.innerHTML = '<ul><li>1<li>2</ul>'; let ul = d.body.firstChild; x.append(ul); \
         [x.innerHTML, ul.ownerDocument === document, ul.lastChild.textContent, d.body.childNodes.length].join()",
        "<ul><li>1</li><li>2</li></ul>,true,2,0",
    );
    // A copy leaves what it was made of.
    check(
        "let d = f.contentDocument, c = d.importNode(x, true); \
         [c === x, c.ownerDocument === d, x.isConnected, c.id, x.ownerDocument === document].join()",
        "false,true,true,x,true",
    );
    check(
        "let s = document.createElement('div'); s.attachShadow({mode: 'open'}).innerHTML = '<b>in</b>'; let r = s.shadowRoot; \
         f.contentDocument.body.append(s, 'text'); [s.shadowRoot === r, r.innerHTML, r.host === s, f.contentDocument.body.textContent].join()",
        "true,<b>in</b>,true,text",
    );
    // What is not one node's own to take stays where it is.
    check(
        "let d = f.contentDocument; try { d.body.append(document) } catch (e) { e.name + d.body.contains(x) + x.contains(d.body) + x.isSameNode(d) + x.compareDocumentPosition(d) }",
        "NotSupportedErrorfalsefalsefalse37",
    );
}

#[test]
fn functions_of_one_page_are_for_the_other_too() {
    check(
        "let w = f.contentWindow, d = w.document; let el = d.createElement('p'); \
         Node.prototype.appendChild.call(d.body, el); let get = Object.getOwnPropertyDescriptor(Element.prototype, 'id').set; \
         get.call(el, 'z'); let heard = []; EventTarget.prototype.addEventListener.call(w, 'hey', e => heard.push(e.currentTarget === w)); \
         w.dispatchEvent(new w.Event('hey')); w.dispatchEvent(new CustomEvent('hey', {detail: {n: 1}})); \
         [d.body.innerHTML, heard, getComputedStyle(el).display, w.getComputedStyle(x).display].join()",
        "<p id=\"z\"></p>,true,true,block,block",
    );
    // Lists of the other page can be gone through.
    check(
        "let d = f.contentDocument; d.body.innerHTML = '<a></a><b></b>'; \
         [Array.from(d.body.children, c => c.tagName), [...d.querySelectorAll('*')].length, d.body.children[1].tagName, \
         Object.keys(d.body.dataset).length, d.forms.length].join()",
        "A,B,5,B,0,0",
    );
}

#[test]
fn a_script_runs_as_the_page_that_it_is_in() {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>");
    let says = p.run(
        "var here = 'outer'; let d = f.contentDocument, s = d.createElement('script'); \
         s.text = 'var here = \"inner\"; window.self === parent; var up = parent.here; Promise.resolve().then(() => parent.late = here)'; \
         d.body.append(s); [here, f.contentWindow.here, f.contentWindow.up, window.late].join()",
    );
    assert_eq!(says, "outer,inner,outer,");
    assert_eq!(p.run("late"), "inner");
}

#[test]
fn a_page_is_written_into_a_frame() {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>");
    let says = p.run(
        "let n = []; f.onload = () => n.push('load', f.contentDocument.readyState); let d = f.contentDocument, w = f.contentWindow; d.open(); \
         d.write('<!doctype html><title>T</title><body class=c><p>one<script>var a = document.body.childNodes.length; \
         document.write(\"<i>two</i>\")</scr' + 'ipt>'); \
         let mid = [w.a, d.body.innerHTML.length > 9, d.title, d === f.contentDocument, d.readyState]; d.write('<b id=z>three</b>'); d.close(); \
         [...mid, d.getElementById('z').textContent, d.querySelector('i').textContent, d.body.className].join()",
    );
    assert_eq!(says, "1,true,T,true,loading,three,two,c");
    let inner = Rc::clone(&p.inner);
    finish(&mut inner.borrow_mut()[0]);
    // Whoever holds it says when all that it needs is there.
    inner.borrow_mut()[0].host.read_so_far(true);
    inner.borrow_mut()[0].host.is_written();
    finish(&mut inner.borrow_mut()[0]);
    assert_eq!(p.run("n.join()"), "load,complete");
    // Again, and what was there is gone.
    let says = p.run(
        "d.open(); d.write('again'); d.close(); d.body.innerHTML + d.querySelectorAll('b').length",
    );
    assert_eq!(says, "again0");
}

#[test]
fn an_observer_watches_what_is_in_the_other_page() {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>");
    p.run(
        "var d = f.contentDocument, n = [], o = new MutationObserver(all => all.forEach(r => n.push(r.type, r.target === d.body))); \
         o.observe(d.body, {childList: true}); o.observe(x, {attributes: true}); d.body.append('x'); x.id = 'y'",
    );
    assert_eq!(p.run("n.join()"), "attributes,false,childList,true");
    p.run("n.length = 0; o.disconnect(); d.body.append('x'); y.id = 'x'; new ResizeObserver(() => 0).observe(d.body)");
    assert_eq!(p.run("n.length + '' + new IntersectionObserver(() => 0, {threshold: [0, .5]}).observe(d.body)"), "0undefined");
}

#[test]
fn a_frame_is_on_the_window_by_its_name_and_its_number() {
    let mut p = Page::new("<iframe id=g name=g></iframe><iframe id=h></iframe><p id=k><b name=k>");
    let says = p.run(
        "let e = document.getElementById('g'); [g === e.contentWindow, window[0] === g, h.tagName, k.tagName, \
         window[1] === h.contentWindow, typeof window[2], typeof window['01']].join()",
    );
    assert_eq!(says, "true,true,IFRAME,P,true,undefined,undefined");
    assert_eq!(
        p.run("e.name = 'l'; k.id = 'm'; [l === e.contentWindow, typeof k, g === e, m.id].join()"),
        "true,undefined,true,m"
    );
}

/// What is in a frame until its page comes is empty, and whoever kept the window has that of
/// the page when it is there.
#[test]
fn a_frame_that_waits_for_its_page_is_empty_until_then() {
    let mut p = Page::new("<iframe id=f src=/in></iframe><p id=x>");
    let says = p.run(
        "var w = f.contentWindow, d = f.contentDocument; d.body.append('early'); \
         [w === f.contentWindow, w.document === d, w.document.body.textContent, w.nothing, 'Array' in w, w.Array === Array, \
          (w.mine = 5, w.mine), w.window === w, w.parent === window, w.closed].join()",
    );
    assert_eq!(says, "true,true,early,,true,false,5,true,true,false");
}

#[test]
fn what_goes_through_a_tree_is_made_where_that_is() {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>");
    let says = p.run(
        "let d = f.contentDocument; d.body.innerHTML = '<i>a<!--c--></i>'; \
         let w = document.createTreeWalker(d.body, NodeFilter.SHOW_COMMENT, n => n.data === 'c' ? 1 : 2), i = document.createNodeIterator(d.body); \
         let r = document.createRange(); r.selectNode(x); \
         [w.nextNode().data, i.nextNode() === d.body, new XMLSerializer().serializeToString(d.body.firstChild), \
          document.evaluate('string(i)', d.body).stringValue, r.intersectsNode(d.body), getSelection().containsNode(d.body)].join()",
    );
    assert_eq!(
        says,
        "c,true,<i xmlns=\"http://www.w3.org/1999/xhtml\">a<!--c--></i>,a,false,false"
    );
}

#[test]
fn a_range_is_of_the_page_that_its_ends_are_in() {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>here");
    let says = p.run(
        "let d = f.contentDocument, r = document.createRange(); d.body.innerHTML = '<i>abc</i><b>def</b>'; r.mine = 1; r.setStart(x, 0); \
         r.setStart(d.querySelector('i').firstChild, 1); r.setEnd(d.querySelector('b').firstChild, 2); \
         let s = f.contentWindow.getSelection(); s.addRange(r); getSelection().addRange(r); \
         let says = [r + '', r.mine, r.startContainer.ownerDocument === d, r instanceof Range, s + '', getSelection().rangeCount]; \
         r.selectNodeContents(x); says.push(r + '', r.collapsed, r.commonAncestorContainer === x); says.join()",
    );
    assert_eq!(says, "bcde,1,true,true,bcde,0,here,false,true");
}

#[test]
fn a_page_that_is_gone_is_nobodys() {
    let mut p = Page::new("<iframe id=f></iframe><p id=x>");
    p.run(
        "var w = f.contentWindow, d = w.document, b = d.body, fn = w.eval('() => document.body')",
    );
    p.inner.borrow_mut().clear();
    assert_eq!(p.run("try { b.id } catch (e) { e.name }"), "TypeError");
    assert_eq!(
        p.run("try { x.append(b) } catch (e) { e.name }"),
        "TypeError"
    );
    assert_eq!(p.run("try { fn() } catch (e) { e.name }"), "TypeError");
    assert_eq!(
        p.run("x.isConnected + '' + (f.contentWindow === w)"),
        "truefalse"
    );
}

use std::rc::Rc;

#[test]
fn what_a_page_took_from_a_frame_that_is_gone_works_on_what_is_there() {
    // How programs that record a visit get at members that nobody has put another in place of.
    check(
        "let w = f.contentWindow, get = (c, n) => Object.getOwnPropertyDescriptor(w[c].prototype, n).get; \
         let root = get('Element', 'shadowRoot'), up = get('Node', 'parentNode'), kids = get('Node', 'childNodes'), \
         has = w.Node.prototype.contains, Seen = w.MutationObserver, listen = w.EventTarget.prototype.addEventListener; \
         f.remove(); x.innerHTML = '<b>1</b>'; let b = x.firstChild, log = []; \
         new Seen(all => log.push(all.length)).observe(x, { childList: true }); \
         listen.call(b, 'click', () => log.push('click')); b.click(); \
         let gone = () => { try { return get('Document', 'body').call(w.document) === document.body } catch (e) { return 'no' } }; \
         [root.call(b), up.call(b) === x, kids.call(x).length, has.call(x, b), log, gone(), \
         document.createElement('i') instanceof HTMLElement].join('|')",
        "|true|1|true|click|false|true",
    );
}
