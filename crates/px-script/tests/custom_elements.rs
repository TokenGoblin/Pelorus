//! Elements that a script gives a meaning.

mod page;

use page::Page;

/// Run a script, and expect what it comes to.
#[track_caller]
fn check(html: &str, js: &str, expected: &str) {
    assert_eq!(Page::new(html).run(js), expected, "{js}");
}

/// A class that writes down what it is told.
const NOTED: &str = "var s = []; class N extends HTMLElement { \
    static observedAttributes = ['a', 'b']; \
    constructor() { super(); s.push('new ' + this.id) } \
    connectedCallback() { s.push('in ' + this.id + this.isConnected) } \
    disconnectedCallback() { s.push('out ' + this.id + this.isConnected) } \
    attributeChangedCallback(...a) { s.push(a.map(String).join(':')) } }; ";

#[track_caller]
fn noted(html: &str, js: &str, expected: &str) {
    check(html, &format!("{NOTED}{js}; s.join()"), expected);
}

#[test]
fn what_is_there_already_gets_its_meaning_in_order() {
    noted(
        "<x-n id=1 b=2 c=3 a=1><x-n id=2 a=5></x-n></x-n><x-m></x-m>",
        "customElements.define('x-n', N)",
        "new 1,b:null:2:null,a:null:1:null,in 1true,new 2,a:null:5:null,in 2true",
    );
    check(
        "<x-n id=e></x-n>",
        "let before = e instanceof HTMLElement && !('go' in e); e.mine = 1; customElements.define('x-n', class N extends HTMLElement { go() { return 7 } }); before + ' ' + e.go() + e.mine + Object.prototype.toString.call(e) + (e.constructor === customElements.get('x-n'))",
        "true 71[object HTMLElement]true",
    );
}

#[test]
fn what_is_made_later_is_ready_at_once() {
    noted(
        "",
        "customElements.define('x-n', N); let e = document.createElement('x-n'); s.push(e instanceof N); e.id = 'e'; \
         e.setAttribute('a', 1); e.setAttribute('a', 2); e.setAttribute('z', 2); e.removeAttribute('a'); \
         document.body.append(e); document.body.prepend(e); e.remove(); s.push('end')",
        "new ,true,a:null:1:null,a:1:2:null,a:2:null:null,in etrue,out etrue,in etrue,out efalse,end",
    );
    noted(
        "<div id=d></div>",
        "customElements.define('x-n', N); d.innerHTML = '<x-n id=1 a=q><p><x-n id=2></x-n></p></x-n>'; s.push('set'); d.textContent = ''",
        "new 1,a:null:q:null,in 1true,new 2,in 2true,set,out 1false,out 2false",
    );
    noted(
        "",
        "customElements.define('x-n', N); let e = new N; s.push(e.localName + e.outerHTML + (document.createElement('X-N') instanceof N))",
        "new ,new ,x-n<x-n></x-n>true",
    );
    noted(
        "<x-n id=1></x-n>",
        "customElements.define('x-n', N); s.length = 0; let c = document.getElementById('1').cloneNode(); s.push(c instanceof N)",
        "new 1,true",
    );
    noted(
        "<template id=t><x-n id=1></x-n></template>",
        "customElements.define('x-n', N); let c = t.content.cloneNode(true); s.push('copied'); document.body.append(c); let i = document.importNode(t.content, true); s.push('taken')",
        "copied,new 1,in 1true,new 1,taken",
    );
}

/// What one of them does while it is told does not run what the others wait for.
#[test]
fn each_is_told_before_the_script_goes_on() {
    check(
        "<div id=d></div>",
        "var s = []; customElements.define('x-a', class extends HTMLElement { static observedAttributes = ['q']; \
           connectedCallback() { s.push('a' + this.id); this.setAttribute('q', 1); s.push('after') } attributeChangedCallback() { s.push('q') } }); \
         d.innerHTML = '<x-a id=1></x-a><x-a id=2></x-a>'; s.join()",
        "a1,q,after,a2,q,after",
    );
}

#[test]
fn a_definition_is_checked() {
    let no = |name: &str, what: &str, error: &str| {
        let js = format!(
            "try {{ customElements.define({name}, {what}); 'defined' }} catch (e) {{ e.name }}"
        );
        check("", &js, error);
    };
    no("'plain'", "class extends HTMLElement {}", "SyntaxError");
    no("'X-y'", "class extends HTMLElement {}", "SyntaxError");
    no("'font-face'", "class extends HTMLElement {}", "SyntaxError");
    no("'x-y'", "() => 1", "TypeError");
    no(
        "'x-y'",
        "class extends HTMLElement { get connectedCallback() { return 5 } }",
        "TypeError",
    );
    no(
        "'x-y'",
        "class extends HTMLParagraphElement {}, {extends: 'p'}",
        "NotSupportedError",
    );
    check(
        "",
        "class A extends HTMLElement {} customElements.define('x-a', A); let s = customElements.getName(A) + customElements.get('x-b'); try { customElements.define('x-b', A) } catch (e) { s + e.name }",
        "x-aundefinedNotSupportedError",
    );
    check(
        "",
        "class A extends HTMLElement {} try { new A } catch (e) { e.name + e.message }",
        "TypeErrorillegal constructor",
    );
}

#[test]
fn one_that_fails_stays_what_it_was() {
    let mut p = Page::new("<x-a id=1></x-a><x-a id=2></x-a>");
    assert_eq!(
        p.run(
            "var n = 0, m; onerror = t => { m = t; return true }; \
             customElements.define('x-a', class A extends HTMLElement { constructor() { super(); if (++n == 1) throw new Error('no') } connectedCallback() { this.on = 1 } }); \
             let [a, b] = document.querySelectorAll('x-a'); m + n + (a instanceof HTMLElement) + a.on + b.on",
        ),
        "Uncaught Error: no2trueundefined1"
    );
    assert_eq!(
        p.run("document.body.append(a); n + '' + a.on"),
        "2undefined",
        "it has no second try"
    );
}

#[test]
fn a_page_can_wait_for_a_meaning() {
    let mut p = Page::new("");
    p.run("var s = []; let w = customElements.whenDefined('x-a'); s.push(w === customElements.whenDefined('x-a')); w.then(c => s.push(c.name)); class A extends HTMLElement {} customElements.define('x-a', A); customElements.whenDefined('x-a').then(c => s.push(c === A)); customElements.whenDefined('a').catch(e => s.push(e.name))");
    assert_eq!(p.run("s.join()"), "true,A,true,SyntaxError");
}
