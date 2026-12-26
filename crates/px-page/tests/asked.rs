//! What a script asks of the style of a page is known without laying it out, and what it asks
//! next is as if it had been laid out.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod bench;

use bench::Bench;

/// What a page says in its title after `script`, with these rules and this in it.
fn said(css: &str, body: &str, script: &str) -> String {
    let b = Bench::new(&format!(
        "<!doctype html><title></title><style>* {{ margin: 0 }} {css}</style>{body}\
         <script>const $ = s => document.querySelector(s), all = [];\
         const say = (...v) => {{ all.push(...v); document.title = all.join('|') }};\
         const css = (e, name, part) => getComputedStyle(e, part)[name];\
         onload = () => {{ {script} }}</script>"
    ));
    b.title
}

#[test]
fn a_change_is_in_the_next_answer_of_either_kind() {
    let out = said(
        ".a { width: 40px; height: 10px; color: red } .b { height: 30px; color: blue }
         .b::before { content: 'x' }",
        "<div id=d class=a></div><p id=p>one</p>",
        "const d = $('#d'); say(css(d, 'color'), $('#p').offsetTop);\
         d.className = 'a b'; say(css(d, 'color'), css(d, 'content', '::before'));\
         say(css(d, 'height'), $('#p').offsetTop);\
         d.className = 'a'; say(css(d, 'color'), css(d, 'content', '::before'));\
         d.style.height = '50px'; say(css(d, 'color'), $('#p').offsetTop, css(d, 'height'));\
         d.remove(); say(css(d, 'color') === '', css($('#p'), 'display'), $('#p').offsetTop)",
    );
    assert_eq!(
        out,
        "rgb(255, 0, 0)|10|rgb(0, 0, 255)|\"x\"|30px|30|rgb(255, 0, 0)|none|rgb(255, 0, 0)|50|\
         50px|true|block|0"
    );
}

#[test]
fn what_was_made_before_it_was_put_in_has_its_names() {
    let out = said(
        ".k { color: blue } #i { height: 7px }",
        "<div id=d>x</div>",
        "const e = document.createElement('p'); e.className = 'k'; e.id = 'i';\
         e.style.opacity = '.5'; $('#d').title = 'a'; say(css($('#d'), 'opacity'));\
         document.body.append(e); say(css(e, 'color'), css(e, 'opacity'), e.offsetHeight)",
    );
    assert_eq!(out, "1|rgb(0, 0, 255)|0.5|7");
}

#[test]
fn a_length_is_as_it_is_written_or_as_it_came_out() {
    let out = said(
        "#o { width: 80px } #i { width: 50%; margin: 5px auto; padding-left: 10% }",
        "<div id=o><div id=i></div></div>",
        "const i = $('#i'); say(css(i, 'marginTop'), css(i, 'marginLeft'));\
         $('#o').style.width = '60px';\
         say(css(i, 'marginTop'), css(i, 'marginLeft'), css(i, 'paddingLeft'), css(i, 'width'))",
    );
    assert_eq!(out, "5px|16px|5px|12px|6px|30px");
}

#[test]
fn the_text_that_is_seen_goes_by_what_is_displayed() {
    let out = said(
        ".h { display: none } .c { display: contents } i { visibility: hidden }",
        "<div id=d>a<span>b</span> <i>c</i></div><details><summary>s</summary><p>in</p></details>\
         <video id=v><b>old</b></video>",
        "const d = $('#d'), s = $('span'), p = $('p');\
         say(d.innerText, d.checkVisibility()); s.className = 'h';\
         say(d.innerText, s.innerText, s.checkVisibility()); d.className = 'h';\
         say(d.innerText, d.checkVisibility(), s.checkVisibility()); d.className = 'c';\
         say(d.innerText, d.checkVisibility()); d.className = ''; s.className = '';\
         say(s.innerText, s.checkVisibility(), p.checkVisibility());\
         $('details').open = true; say(p.checkVisibility(), $('b').checkVisibility())",
    );
    assert_eq!(
        out,
        "ab|true|a|b|false|ab c|false|false|a|false|b|true|false|true|false"
    );
}

#[test]
fn a_question_that_hangs_on_a_size_is_answered_by_one() {
    let out = said(
        "#o { container-type: inline-size; width: 90px } p { color: red }
         @container (max-width: 50px) { p { color: blue } }",
        "<div id=o><p id=p>a</p></div>",
        "const p = $('#p'); say(css(p, 'color')); $('#o').style.width = '40px';\
         say(css(p, 'color')); $('#o').style.width = '60px'; say(css(p, 'color'))",
    );
    assert_eq!(out, "rgb(255, 0, 0)|rgb(0, 0, 255)|rgb(255, 0, 0)");
}

#[test]
fn a_question_is_where_a_transition_begins() {
    // Asked in between, the second change goes on from the first one.
    let run = |ask: &str| {
        said(
            "#d { opacity: 1; transition: opacity 1000s linear }",
            "<div id=d></div>",
            &format!(
                "const d = $('#d'); d.style.transition = 'none'; d.style.opacity = 0; {ask}\
                 d.style.transition = ''; d.style.opacity = 1;\
                 say(css(d, 'opacity') < 0.5, d.offsetWidth > 0, css(d, 'opacity') < 0.5)"
            ),
        )
    };
    assert_eq!(run("css(d, 'opacity');"), "true|true|true");
    assert_eq!(run("d.offsetWidth;"), "true|true|true");
    assert_eq!(run(""), "false|true|false");
}

#[test]
fn a_page_with_shadow_trees_is_asked_as_any_other() {
    let out = said(
        "#h { color: red } #h.n { color: blue }",
        "<div id=h><span>s</span></div>",
        "const h = $('#h'), r = h.attachShadow({ mode: 'open' });\
         r.innerHTML = '<style>b { height: 20px; display: block } :host(.n) b { opacity: .5 }\
           </style><b><slot></slot></b>';\
         const b = r.querySelector('b'); say(css(b, 'opacity'), css($('span'), 'color'));\
         h.className = 'n'; say(css(b, 'opacity'), css($('span'), 'color'), h.offsetHeight);\
         h.className = ''; say(css(b, 'opacity'), h.innerText)",
    );
    assert_eq!(out, "1|rgb(255, 0, 0)|0.5|rgb(0, 0, 255)|20|1|s");
}

#[test]
fn elements_that_differ_in_a_picture_only_have_their_own() {
    let card = |p: &str| format!("<p><b style='background-image: url({p})'>x</b></p>");
    let cards = ["one.png", "two.png", "/three.png", "//b.example/f.png"].map(card);
    // Nobody answers for the pictures, so it never is whole.
    let out = Bench::new(&format!(
        "<!doctype html><title></title><style>b {{ display: block }}</style>{}<table><tr>\
         <td background=a.gif>x<td background=b.gif>x</table><script>const all = [];\
         const say = v => document.title = (all.push(v), all.join('|'));\
         const its = e => getComputedStyle(e).backgroundImage;\
         for (const e of document.querySelectorAll('b, td')) say(its(e));\
         const b = document.querySelector('b'); b.style.backgroundImage = 'url(five.png)';\
         say(its(b)); say(b.style.backgroundImage)</script>",
        cards.concat()
    ))
    .title;
    // A path without its drive is on that of the folder the test runs in.
    let here = std::env::current_dir().unwrap();
    let drive = if cfg!(windows) {
        &here.to_str().unwrap()[..2]
    } else {
        ""
    };
    let at = |p: &str| {
        let own = p.starts_with('/');
        let drive = if own && cfg!(windows) {
            format!("/{drive}")
        } else {
            String::new()
        };
        format!("url(\"file://{drive}{p}\")")
    };
    let all = ["/one.png", "/two.png", "/three.png", "b.example/f.png"];
    let mut want: Vec<String> = all
        .into_iter()
        .chain(["/a.gif", "/b.gif"])
        .map(at)
        .collect();
    want.extend([at("/five.png"), "url(\"five.png\")".to_owned()]);
    assert_eq!(out, want.join("|"));
}

#[test]
fn what_is_placed_in_a_link_moves_with_it() {
    // Every one of these is laid out with what is left of the page before it, and compared
    // with that page laid out anew.
    let out = said(
        "p { white-space: nowrap } a { position: relative } i { position: absolute; top: 0;\
           right: 0; width: 5px; height: 5px } u { position: absolute; inset: 0 } .f { float: left }",
        "
         <p id=o>one</p><div><p>two <a id=a>three<i></i></a></p><p>four <a>five <b class=f>x<u></u>\
           </b></a></p><a><p>card<i></i></p></a></div>",
        "const a = $('#a'), i = $('i'), r = e => e.getBoundingClientRect();\
         const at = () => say(r(i).right === r(a).right, r(i).top === r(a).top);\
         at(); const w = r(a).width; $('#o').textContent = 'one and a half'; at();\
         a.firstChild.data = 'three and more'; at(); say(r(a).width > w);\
         $('#o').style.height = '99px'; at(); $('.f').firstChild.data = 'xyz';\
         const u = $('u'); say(r(u).width === r(u.closest('a')).width);\
         u.closest('a').firstChild.data = 'and five '; at();\
         say(r(u).width === r(u.closest('a')).width); a.style.position = 'static';\
         say(r(i).right === innerWidth); a.style.position = ''; at();\
         $('div').style.width = '150px'; at();\
         say(r(document.querySelectorAll('i')[1]).right - r($('div')).left)",
    );
    let t = |n: usize| vec!["true"; n].join("|");
    assert_eq!(out, format!("{}|150", t(18)));
}

#[test]
fn a_drawing_without_a_shape_is_as_wide_as_it_says() {
    let out = said(
        "svg { display: block }",
        "<svg id=a width=40></svg>\
         <svg id=b width=40 viewBox='0 0 2 1'></svg><svg id=c width=40 height=8></svg>\
         <svg id=d width=40 style='height: 90px; width: auto'></svg>",
        "for (const e of document.querySelectorAll('svg')) { const r = e.getBoundingClientRect();\
           say(r.width + ' ' + r.height) }",
    );
    assert_eq!(out, "40 150|40 20|40 8|40 90");
}

/// A page asks for a property by its name in script to learn whether there is one.
#[test]
fn a_property_with_a_prefix_has_a_name_in_both_cases() {
    let out = said(
        "p { scroll-margin: 1px 2px }",
        "<p>x</p>",
        "const s = $('p').style;\
         say(['WebkitAppearance', 'webkitAppearance', '-webkit-appearance', 'appearance',\
              'WebkitTransform', 'scrollMargin', 'pageBreakInside', 'MozAppearance', 'Appearance',\
              'WebkitNothing'].filter(n => n in s).length, typeof s.WebkitTransform);\
         s.WebkitTextStroke = '1px red'; s.textWrap = 'balance';\
         say(s.webkitTextStroke, s.textWrap, css($('p'), 'scrollMargin'));\
         s.WebkitTextStroke = ''; say(s.cssText)",
    );
    assert_eq!(
        out,
        "7|string|1px red|balance|1px 2px|text-wrap-mode: wrap; text-wrap-style: balance;"
    );
}
