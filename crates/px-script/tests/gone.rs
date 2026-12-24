//! What a script has thrown away goes, and what it still has a way to stays as it was.

mod page;

use page::Page;

/// Enough of them for it to be looked, with what is made before kept or not.
#[cfg(test)]
const CROWD: &str = "for (let i = 0; i < 25; i++) { const d = document.createElement('div');\
    d.innerHTML = '<b>x</b>'.repeat(500); }";

#[cfg(test)]
fn open() -> Page {
    let mut p = Page::new("<div id=here></div>");
    p.host.set_reading(false);
    p
}

#[cfg(test)]
fn idle(p: &mut Page) {
    p.host.take_asks();
    while p.host.step() != px_script::Step::Idle {}
}

/// Runs `made`, then so much that everything that can go goes, twice; then `asked`.
#[track_caller]
fn after(made: &str, asked: &str, expected: &str) {
    let mut p = open();
    p.run(&format!("{{ {made} }} 0"));
    for _ in 0..2 {
        p.run(&format!("setTimeout(() => {{ {CROWD} }}); 0"));
        idle(&mut p);
        p.run("setTimeout(() => 0); 0");
        idle(&mut p);
    }
    let left = p.arena.borrow().len();
    assert!(left < 20_000, "{left} nodes are left");
    assert_eq!(p.arena.borrow().validate(), Ok(()));
    assert_eq!(p.run(asked), expected, "{made}");
    assert_eq!(p.host.uncaught_errors(), Vec::<String>::new());
}

#[test]
fn what_a_script_has_a_way_to_stays_with_all_that_is_on_it() {
    // By a variable, and all of the tree it is in.
    after(
        "const a = document.createElement('div'); a.innerHTML = '<p><i id=i>one</i></p>two';\
         a.mine = 1; a.firstChild.mine = { of: 'p' }; var kept = a.querySelector('i')",
        "const p = kept.parentNode; [p.mine.of, p.parentNode.mine, p.parentNode.outerHTML,\
          p.parentNode.querySelector('i') === kept].join()",
        "p,1,<div><p><i id=\"i\">one</i></p>two</div>,true",
    );
    // By a function that is called later, and by one that listens to what is in the page.
    after(
        "const a = document.createElement('div'); a.x = 5; a.onclick = () => a.x++;\
         var later = () => { a.click(); return a.x };\
         const b = document.createElement('b'); b.textContent = 'late';\
         here.addEventListener('click', () => here.append(b))",
        "here.click(); [later(), later(), here.innerHTML].join()",
        "6,7,<b>late</b>",
    );
    // By what belongs to it, a list of it, a range in it, an event at it and a walk of it.
    after(
        "const of = n => { const e = document.createElement('p'); e.innerHTML = '<i>' + n; return e };\
         var style = of(1).style, list = of(2).childNodes, live = of(3).getElementsByTagName('i'),\
           range = new Range(), walk = document.createTreeWalker(of(5)), seen;\
         range.selectNodeContents(of(4)); const e = of(6);\
         e.onfoo = null; e.addEventListener('foo', v => seen = v); e.dispatchEvent(new Event('foo'));\
         style.color = 'red'",
        "[style.color, list[0].textContent, live[0].textContent, range.toString(), \
          walk.nextNode().textContent, seen.target.textContent].join()",
        "red,2,3,4,5,6",
    );
}

#[test]
fn a_shadow_tree_a_template_and_another_document_stay_too() {
    after(
        "const h = document.createElement('div'); h.attachShadow({ mode: 'open' }).innerHTML = '<u>in</u>';\
         var u = h.shadowRoot.firstChild; h.said = 'host';\
         const t = document.createElement('template'); t.innerHTML = '<s>deep</s>'; t.said = 'template';\
         var s = t.content.firstChild;\
         var i = new DOMParser().parseFromString('<title>other</title><i>doc</i>', 'text/html')\
           .querySelector('i')",
        "[u.getRootNode().host.said, s.textContent, s.parentNode.nodeName, i.ownerDocument.title].join()",
        "host,deep,#document-fragment,other",
    );
}

#[test]
fn what_nobody_has_a_way_to_goes() {
    let mut p = open();
    // Each has a listener that has a way to it, and all have one that is the page's.
    p.run(
        "var clicks = 0, all = () => clicks++; here.addEventListener('click', all);\
         function row() { const r = document.createElement('div'), i = document.createElement('i');\
           r.append(i, 'text'); r.className = 'row'; r.data = { r, i }; i.style.color = 'red';\
           r.onclick = () => r.remove(); i.addEventListener('click', all);\
           r.attachShadow({ mode: 'closed' }).innerHTML = '<slot></slot>'; here.replaceChildren(r) }; 0",
    );
    let mut most = 0;
    for _ in 0..30 {
        p.run("setTimeout(() => { for (let i = 0; i < 400; i++) row() }); 0");
        idle(&mut p);
        most = most.max(p.arena.borrow().len());
    }
    assert!(most < 25_000, "{most}");
    assert_eq!(
        p.run("here.click(); here.firstChild.firstChild.click(); [clicks, here.children.length].join()"),
        "3,0"
    );
}

/// What is told of something later is still there then.
#[test]
fn a_picture_on_its_way_is_told_that_it_came() {
    let mut p = open();
    p.run("var came = ''; new Image().src = '/a.png'; const i = new Image(); i.onload = () => came += 'came'; i.src = '/b.png'; 0");
    let nodes: Vec<px_dom::NodeId> = p
        .host
        .take_asks()
        .into_iter()
        .filter_map(|a| match a {
            px_script::Ask::Picture { node } => Some(node),
            _ => None,
        })
        .collect();
    assert_eq!(nodes.len(), 2);
    for _ in 0..2 {
        p.run(&format!("setTimeout(() => {{ {CROWD} }}); 0"));
        idle(&mut p);
    }
    for n in nodes {
        p.host
            .fire(px_script::Target::Node(n), &px_script::Fired::plain("load"));
    }
    assert_eq!(p.run("came"), "came");
}

/// A site that makes a photo smaller on a canvas makes a new one for each. All canvases of a
/// page have so much room together.
#[test]
fn the_pixels_of_a_canvas_go_with_it() {
    let mut p = open();
    p.run("var kept = document.createElement('canvas'); kept.width = 7; kept.getContext('2d'); 0");
    for _ in 0..12 {
        p.run("setTimeout(() => { const c = document.createElement('canvas'); c.width = 4000; c.height = 1000;\
               c.getContext('2d'); new OffscreenCanvas(3000, 1000).getContext('2d') }); 0");
        idle(&mut p);
    }
    let made = p
        .drawn
        .borrow()
        .iter()
        .filter(|d| d.starts_with("new "))
        .count();
    let gone = p.drawn.borrow().iter().filter(|d| *d == "drop").count();
    assert_eq!(made, 25);
    assert!((18..25).contains(&gone), "{gone}");
    assert_eq!(p.run("kept.getContext('2d').canvas === kept"), "true");
}
