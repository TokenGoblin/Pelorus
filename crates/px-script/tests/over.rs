//! What a page has over itself, what is selected in it, and what its elements say of
//! themselves.

mod page;

use page::Page;
use px_script::{Fired, Step, Target};

#[track_caller]
fn check(js: &str, expected: &str) {
    let mut p = Page::new("<p id=x>");
    assert_eq!(p.run(js), expected, "{js}");
    assert_eq!(p.host.uncaught_errors(), Vec::<String>::new());
}

fn tried(what: &str) -> String {
    format!("(() => {{ try {{ {what}; return 'ok' }} catch (e) {{ return e.name }} }})()")
}

#[test]
fn a_dialog_opens_and_closes_by_the_book() {
    let js =
        "let d = document.createElement('dialog'); let r = [d.open, d.returnValue, d.closedBy]; ";
    check(
        &format!("{js} r.push({}); r.join()", tried("d.showModal()")),
        "false,,none,InvalidStateError",
    );
    check(
        &format!(
            "{js} x.append(d); d.show(); r = [d.open, d.matches(':modal'), {}]; d.close('v'); d.showModal(); \
             r.push(d.returnValue, d.matches(':modal'), {}, d.closedBy); d.remove(); r.push(d.matches(':modal')); r.join()",
            tried("d.showModal()"),
            tried("d.show()"),
        ),
        "true,false,InvalidStateError,v,true,InvalidStateError,closerequest,false",
    );
}

#[test]
fn a_popover_shows_and_hides() {
    check(
        &format!(
            "let r = [x.popover, {}]; x.popover = 'nonsense'; r.push(x.popover, x.getAttribute('popover')); \
             x.showPopover(); r.push(x.matches(':popover-open'), x.togglePopover(), x.togglePopover(true), {}); \
             x.popover = null; r.push(x.matches(':popover-open'), x.hasAttribute('popover')); r.join()",
            tried("x.showPopover()"),
            tried("x.showPopover()"),
        ),
        ",NotSupportedError,manual,nonsense,true,false,true,ok,false,false",
    );
    // One opens, another goes; one in another does not make it.
    check(
        "x.innerHTML = '<i popover id=a><b popover id=b></b></i><u popover id=c></u>'; \
         let open = () => [a, b, c].filter(e => e.matches(':popover-open')).map(e => e.id).join(''); \
         a.showPopover(); b.showPopover(); let r = [open()]; c.showPopover(); r.push(open()); \
         a.onbeforetoggle = e => e.preventDefault(); a.showPopover(); r.push(open()); r.join()",
        "ab,c,c",
    );
}

#[test]
fn a_selection_is_the_pages_own() {
    check(
        "x.innerHTML = 'one <b>two</b> three'; let s = getSelection(); let r = [s.type, s.rangeCount, s.anchorNode, s === document.getSelection()]; \
         s.selectAllChildren(x); r.push(s.type, String(s), s.isCollapsed); s.collapse(x.firstChild, 1); s.extend(x.lastChild, 2); \
         r.push(String(s), s.focusOffset, s.containsNode(x.querySelector('b')), s.getRangeAt(0).startOffset); \
         s.setBaseAndExtent(x.lastChild, 2, x.firstChild, 1); r.push(s.anchorOffset, s.focusOffset, s.direction); \
         s.deleteFromDocument(); r.push(x.textContent); s.removeAllRanges(); r.push(s.rangeCount); r.join('|')",
        "None|0||true|Range|one two three|false|ne two t|2|true|1|2|1|backward|ohree|0",
    );
}

#[test]
fn an_element_says_what_it_is_to_those_who_cannot_see_it() {
    check(
        "x.ariaLabel = 'Close'; x.role = 'button'; x.setAttribute('aria-expanded', 'true'); \
         let r = [x.getAttribute('aria-label'), x.getAttribute('role'), x.ariaExpanded, x.ariaHidden]; \
         x.ariaLabel = null; r.push(x.hasAttribute('aria-label')); JSON.stringify(r)",
        r#"["Close","button","true",null,false]"#,
    );
}

#[test]
fn how_far_something_has_come() {
    check(
        "x.innerHTML = '<progress></progress><progress max=4 value=9></progress><meter min=2 max=8 value=1 low=3></meter>'; \
         let [p, q, m] = x.children; let r = [p.position, p.value, p.max, q.value, q.position, m.value, m.low, m.high, m.optimum]; \
         q.value = 1; r.push(q.position, q.getAttribute('value')); r.join()",
        "-1,0,1,4,1,2,3,8,5,0.25,1",
    );
}

#[test]
fn events_as_pages_wrote_them_once() {
    check(
        "let r = [typeof event]; x.onclick = () => r.push(event.type, event.clientX, event.shiftKey); \
         let e = document.createEvent('MouseEvents'); \
         e.initMouseEvent('click', true, true, window, 1, 0, 0, 7, 8, false, false, true, false, 0, null); x.dispatchEvent(e); \
         r.push(typeof event); r.join()",
        "undefined,click,7,true,undefined",
    );
}

#[test]
fn a_page_has_all_there_is_for_it_when_the_reader_pressed_something() {
    let mut p = Page::new("<div id=a><p id=b></p></div><dialog id=d></dialog>");
    let ask = |of: &str| {
        format!("{of}.requestFullscreen().then(() => log.push('has'), e => log.push(e.name));")
    };
    let end = |p: &mut Page| while p.host.step() == Step::Ran {};
    p.run(
        "var log = []; const now = () => (document.fullscreenElement || {}).id;\
         document.addEventListener('fullscreenchange', e => log.push(e.target.id + '>' + now()));",
    );
    p.run(&ask("a"));
    end(&mut p);
    let press = Fired::of("PointerEvent", "pointerdown");
    p.host.fire(Target::Window, &press);
    p.run(&ask("d"));
    p.run(&ask("document.createElement('p')"));
    end(&mut p);
    assert_eq!(
        p.run("log.splice(0).join()"),
        "TypeError,TypeError,TypeError"
    );
    p.run(&ask("a"));
    end(&mut p);
    p.run(&ask("b"));
    end(&mut p);
    assert_eq!(p.run("log.splice(0).join()"), "a>a,has,b>b,has");
    // One after the other, by the page or by the reader.
    p.run("document.exitFullscreen().then(() => log.push(now()))");
    end(&mut p);
    assert!(p.host.escape());
    end(&mut p);
    assert!(!p.host.escape());
    p.run("document.exitFullscreen().catch(e => log.push(e.name))");
    end(&mut p);
    assert_eq!(p.run("log.splice(0).join()"), "b>a,a,a>undefined,TypeError");
    // What leaves the page has nothing any more.
    p.run(&ask("b"));
    end(&mut p);
    assert_eq!(
        p.run("a.remove(); [now(), document.fullscreenEnabled].join()"),
        ",true"
    );
}
