//! Shadow trees and slots as script has them, and the way of an event through them.

mod page;

use page::Page;

/// Run a script, and expect what it comes to.
#[track_caller]
fn check(html: &str, js: &str, expected: &str) {
    assert_eq!(Page::new(html).run(js), expected, "{js}");
}

#[test]
fn a_shadow_tree_hangs_on_its_host() {
    check(
        "<div id=h><p>light</p></div>",
        "let r = h.attachShadow({mode: 'open'}); r.innerHTML = '<b id=in>x</b>'; \
         [r === h.shadowRoot, r.host === h, r.mode, r instanceof ShadowRoot, r.nodeName, r.innerHTML, h.innerHTML, \
          document.getElementById('in'), r.getElementById('in').textContent, document.querySelector('b'), r.querySelector('b').isConnected].join('|')",
        "true|true|open|true|#document-fragment|<b id=\"in\">x</b>|<p>light</p>||x||true",
    );
    check(
        "<div id=h></div>",
        "let r = h.attachShadow({mode: 'closed'}); let b = r.appendChild(document.createElement('b')); \
         [h.shadowRoot, b.getRootNode() === r, b.getRootNode({composed: true}) === document, b.parentNode === r, b.parentElement, r.parentNode, h.contains(b), b.closest('div')].join('|')",
        "|true|true|true|||false|",
    );
    let no = |html: &str, js: &str, error: &str| {
        let js = format!("try {{ {js}; 'done' }} catch (e) {{ e.name }}");
        check(html, &js, error);
    };
    no(
        "<a id=h></a>",
        "h.attachShadow({mode: 'open'})",
        "NotSupportedError",
    );
    no(
        "<p id=h>",
        "h.attachShadow({mode: 'open'}); h.attachShadow({mode: 'open'})",
        "NotSupportedError",
    );
    no("<p id=h>", "h.attachShadow({})", "TypeError");
    no("<x-y id=h></x-y>", "h.attachShadow({mode: 'open'})", "done");
    no(
        "<div id=h></div>",
        "h.attachShadow({mode: 'open'}).append(h)",
        "HierarchyRequestError",
    );
}

#[test]
fn a_tree_that_came_with_the_markup_is_there() {
    let html = "<div id=h><template shadowrootmode=open><i id=x>s</i></template>l</div>";
    check(
        html,
        "h.shadowRoot.innerHTML + h.childNodes.length + h.querySelector('template')",
        "<i id=\"x\">s</i>1null",
    );
    check(
        html,
        "let had = h.shadowRoot; let r = h.attachShadow({mode: 'open'}); let n = r.childNodes.length; try { h.attachShadow({mode: 'open'}) } catch (e) { `${r === had}${n}${e.name}` }",
        "true0NotSupportedError",
    );
    check(
        "<div id=h></div>",
        "h.innerHTML = '<div><template shadowrootmode=open>a</template></div>'; h.firstChild.shadowRoot + h.innerHTML",
        "null<div><template shadowrootmode=\"open\">a</template></div>",
    );
}

#[test]
fn slots_say_what_is_in_them() {
    let html = "<div id=h>t<b id=b slot=x></b><i id=i></i></div>";
    check(
        html,
        "let r = h.attachShadow({mode: 'open'}); r.innerHTML = '<slot name=x></slot><slot><u>else</u></slot><slot name=y>z<u></u></slot>'; \
         let [x, d, y] = r.querySelectorAll('slot'); \
         [b.assignedSlot === x, i.assignedSlot === d, h.firstChild.assignedSlot === d, x.assignedNodes()[0] === b, d.assignedNodes().length, d.assignedElements().length, \
          y.assignedNodes().length, y.assignedNodes({flatten: true}).length, y.assignedElements({flatten: true}).length, d.name, x.name, x instanceof HTMLSlotElement].join()",
        "true,true,true,true,2,1,0,2,1,,x,true",
    );
    check(
        html,
        "h.attachShadow({mode: 'closed'}).innerHTML = '<slot></slot>'; i.assignedSlot",
        "null",
    );
}

#[test]
fn slots_are_told_when_something_else_is_in_them() {
    let mut p = Page::new("<div id=h><b></b></div>");
    p.run(
        "var s = []; var r = h.attachShadow({mode: 'open'}); r.innerHTML = '<slot></slot><slot name=x></slot>'; \
         r.addEventListener('slotchange', e => s.push((e.target.name || 'd') + e.target.assignedNodes().length)); s.push('end')",
    );
    assert_eq!(p.run("s.join()"), "end,d1");
    p.run("s = []; h.append('a', 'b'); h.firstChild.slot = 'x'; s.push('end')");
    assert_eq!(p.run("s.join()"), "end,d2,x1");
    p.run("s = []; let g = document.createElement('i'); h.append(g); g.remove(); s.push('end')");
    assert_eq!(p.run("s.join()"), "end", "nothing is another than it was");
}

#[test]
fn events_are_told_out_of_a_tree_as_its_hosts() {
    let html = "<div id=o><div id=h><p id=l></p></div></div>";
    let js = |then: &str| {
        format!(
            "var s = []; let r = h.attachShadow({{mode: 'open'}}); r.innerHTML = '<slot id=s></slot><b id=b></b>'; let b = r.getElementById('b'); \
             let name = t => t === window ? 'w' : t === document ? 'd' : t === r ? 'r' : t.id || t.localName; \
             for (let t of [window, document.body, o, h, r, r.getElementById('s'), l, b]) for (let c of [true, false]) \
               t.addEventListener('x', e => s.push(name(e.currentTarget) + ':' + name(e.target) + e.eventPhase), c); {then}; s.join(' ')"
        )
    };
    check(
        html,
        &js("b.dispatchEvent(new Event('x', {bubbles: true, composed: true}))"),
        "w:h1 body:h1 o:h1 h:h2 r:b1 b:b2 b:b2 r:b3 h:h2 o:h3 body:h3 w:h3",
    );
    check(
        html,
        &js("b.dispatchEvent(new Event('x', {bubbles: true}))"),
        "r:b1 b:b2 b:b2 r:b3",
    );
    // What is in a slot goes by way of it, and is told of as itself all the way.
    check(
        html,
        &js("l.dispatchEvent(new Event('x', {bubbles: true}))"),
        "w:l1 body:l1 o:l1 h:l1 r:l1 s:l1 l:l2 l:l2 s:l3 r:l3 h:l3 o:l3 body:l3 w:l3",
    );
    check(
        html,
        &js(
            "let e = new Event('x', {composed: true}); b.dispatchEvent(e); s.push(name(e.target)); e = new Event('x'); b.dispatchEvent(e); s.push(e.target)",
        ),
        "w:h1 body:h1 o:h1 h:h2 r:b1 b:b2 b:b2 h:h2 h r:b1 b:b2 b:b2 ",
    );
}

#[test]
fn the_way_of_an_event_is_told_as_far_as_it_may_be() {
    for (mode, in_the_page) in [
        ("open", "4b r h o body html d w"),
        ("closed", "h o body html d w"),
    ] {
        let js = format!(
            "let r = h.attachShadow({{mode: '{mode}'}}); r.innerHTML = '<b id=b></b>'; let b = r.firstChild, s = []; \
             let name = t => t === window ? 'w' : t === document ? 'd' : t === r ? 'r' : t.id || t.localName; \
             let tell = e => s.push(e.composedPath().map(name).join(' ')); b.addEventListener('x', tell); document.addEventListener('x', tell); \
             b.dispatchEvent(new Event('x', {{bubbles: true, composed: true}})); s.join('|')"
        );
        let expected = format!(
            "b r h o body html d w|{}",
            in_the_page.trim_start_matches('4')
        );
        check("<div id=o><div id=h></div></div>", &js, &expected);
    }
}

#[test]
fn what_goes_on_inside_stays_inside() {
    check(
        "<div id=h></div><i id=i></i>",
        "let r = h.attachShadow({mode: 'open'}); r.innerHTML = '<b></b><u></u>'; let [b, u] = r.children, s = []; \
         h.addEventListener('q', e => s.push(e.target.id + ':' + e.relatedTarget.id)); r.addEventListener('q', e => s.push(e.target.localName + ':' + e.relatedTarget.localName)); \
         let send = to => b.dispatchEvent(new MouseEvent('q', {bubbles: true, composed: true, relatedTarget: to})); send(u); send(i); s.join()",
        "b:u,b:i,h:i",
    );
}

#[test]
fn a_tree_has_its_own_elements_and_scripts() {
    check(
        "<div id=h></div>",
        "var s = []; customElements.define('x-a', class extends HTMLElement { constructor() { super(); this.attachShadow({mode: 'open'}).innerHTML = '<slot></slot>' } \
           connectedCallback() { s.push('in' + this.isConnected) } disconnectedCallback() { s.push('out') } }); \
         let r = h.attachShadow({mode: 'open'}); r.innerHTML = '<x-a>q</x-a>'; let c = document.createElement('script'); c.textContent = 's.push(document.currentScript)'; r.append(c); h.remove(); s.join()",
        "intrue,,out",
    );
}

#[test]
fn a_part_is_named_by_scripts() {
    check(
        "<div id=h part='a b'></div>",
        "h.part.add('c'); h.part.remove('a'); h.part.toggle('d'); let was = h.getAttribute('part'); h.part = 'e'; \
         [was, h.part.contains('e'), h.part.length, h.part === h.part, h.classList.length].join()",
        "b c d,true,1,true,0",
    );
}

/// Markup that a script gives has shadow trees only where it says so.
#[test]
fn templates_are_shadow_trees_where_a_script_asks_for_it() {
    check(
        "<div id=a></div><div id=b></div><div id=c></div>",
        "const html = '<p><template shadowrootmode=open><i>x</i></template></p>';\
         const has = e => { const p = e.querySelector('p');\
           return p.shadowRoot ? p.shadowRoot.textContent : p.firstChild.localName };\
         a.innerHTML = html; b.setHTMLUnsafe(html);\
         const root = c.attachShadow({ mode: 'open' }); root.setHTMLUnsafe(html);\
         const read = new DOMParser().parseFromString(html, 'text/html');\
         const unsafe = Document.parseHTMLUnsafe(html);\
         [a, b, root, read, unsafe].map(has).join() + unsafe.URL",
        "template,x,x,template,xabout:blank",
    );
}
