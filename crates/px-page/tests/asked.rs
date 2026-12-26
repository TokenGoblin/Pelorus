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

/// Found with the web platform tests.
#[test]
fn a_style_is_written_out_as_it_was_written() {
    let out = said(
        "p { color: red; --tone: blue }",
        "<p style='display: none !important'>x</p>",
        "const p = $('p'), s = p.style; s.display = 'block'; s.margin = '1px'; s.overflow = 'hidden';\
         say(p.getAttribute('style'), s.cssText, p.matches('[style*=\"overflow: hidden\"]'));\
         s.cssText = 'background:red'; say(p.getAttribute('style'));\
         let n = 0; new MutationObserver(l => n += l.length).observe(p, {attributes: true});\
         s.removeProperty('color'); s.background = 'red'; s.width = 'much';\
         say([...getComputedStyle(p)].includes('--tone'), getComputedStyle(document.createElement('p')).length);\
         Promise.resolve().then(() => say(n))",
    );
    assert_eq!(
        out,
        "display: block; margin: 1px; overflow: hidden;|\
         display: block; margin: 1px; overflow: hidden;|true|background: red;|true|0|0"
    );
}

/// How many sites change what they look like.
#[test]
fn a_script_turns_another_look_on() {
    let out = said(
        "",
        "<link rel='alternate stylesheet' title=dark href='data:text/css,p{color:rgb(1,2,3)}'><p>x</p>",
        "const l = $('link'), now = () => css($('p'), 'color') === 'rgb(1, 2, 3)'; const a = now();\
         l.disabled = true; l.disabled = false; l.onload = () => { say(a, now()); l.disabled = true; say(now()) }",
    );
    assert_eq!(out, "false|true|false");
}

#[test]
fn a_part_of_what_is_around_is_told_in_pixels() {
    let out = said(
        ".at { transform: scale(1); width: 200px; height: 100px; border: 3px solid }\
         i { position: fixed; top: 10%; left: 5%; bottom: 50%; width: 10px; height: 10px }",
        "<div class=at><i></i></div>",
        "const i = $('i'); say(css(i, 'top'), css(i, 'left'), css(i, 'bottom'), css(i, 'right'))",
    );
    assert_eq!(out, "10px|10px|50px|180px");
}

/// Old pages reach their forms so.
#[test]
fn a_document_has_its_forms_by_their_names() {
    let out = said(
        "",
        "<form name=login><input name=q value=1></form><img name=logo id=mark src='data:,'><form name=two></form>\
         <form name=two></form><img id=plain src='data:,'><form name=cookie></form><iframe name=inner></iframe>",
        "say(document.login.q.value, document.logo === document.mark, document.two.length, 'plain' in document,\
             typeof document.cookie, document.inner === window.inner, 'late' in document);\
         const f = document.createElement('form'); f.name = 'late'; document.body.append(f);\
         say(document.late === f); f.remove(); say(document.late);\
         document.login = 5; say(document.login)",
    );
    assert_eq!(out, "1|true|2|false|string|true|false|true||5");
}

/// Found with the web platform tests.
#[test]
fn a_form_that_a_table_breaks_apart_has_its_fields() {
    let out = said(
        "",
        "<table><form id=f><tr><td><input name=a value=1><button type=reset id=r></button></td></tr></form></table>\
         <label id=l><input type=checkbox id=c><span id=s>x</span></label>",
        "const a = $('input'); say(a.form === $('#f'), $('#f').elements.length); a.value = 2; $('#r').click(); say(a.value);\
         $('#s').click(); say($('#c').checked); $('#l').click(); say($('#c').checked)",
    );
    assert_eq!(out, "true|2|1|true|false");
}

#[test]
fn a_form_is_not_sent_while_it_is_being_sent() {
    let out = said(
        "",
        "<form id=f action='data:,'><button id=b></button></form>",
        "let n = 0; $('#f').onsubmit = e => { n++; e.target.requestSubmit(); e.preventDefault() };\
         $('#f').requestSubmit(); $('#b').click(); say(n)",
    );
    assert_eq!(out, "2");
}

/// A payment page often makes a frame, hears of it, and only then sends a form there.
#[test]
fn an_empty_frame_has_loaded_the_moment_it_is_there() {
    let out = said(
        "",
        "<iframe id=a></iframe>",
        "const f = document.createElement('iframe'); f.onload = () => say('load'); say('before'); document.body.append(f);\
         say('after'); $('#a').onload = () => say('late')",
    );
    assert_eq!(out, "before|load|after");
}

#[test]
fn a_field_keeps_what_is_chosen_in_it() {
    let out = said(
        "",
        "<input id=a value=abcdef><input id=b value=xyz><textarea id=t>one</textarea>",
        "const a = $('#a'), b = $('#b'), at = e => [e.selectionStart, e.selectionEnd, e.selectionDirection].join();\
         say(at(a), at($('#t'))); a.setSelectionRange(1, 3, 'backward'); say(at(a)); a.focus(); say(at(a)); b.focus(); say(at(a));\
         a.value = 'abcdef'; say(at(a)); a.value = 'new'; say(at(a)); const c = a.cloneNode(); c.value = 'xy'; say(at(c));\
         a.type = 'hidden'; say(a.getAttribute('value'));",
    );
    assert_eq!(
        out,
        "0,0,none|0,0,none|1,3,backward|1,3,backward|1,3,backward|1,3,backward|3,3,none|2,2,none|new"
    );
}

#[test]
fn what_is_wrong_is_told_of_a_field_that_is_off_too() {
    let out = said(
        "",
        "<input id=a required disabled><output id=o>1</output><form id=f><select id=s><option>a<option>b</select></form>",
        "const a = $('#a'); say(a.willValidate, a.checkValidity(), a.validity.valueMissing);\
         const o = $('#o'); o.value = 2; say(o.defaultValue, o.textContent);\
         const s = $('#s'); s.options[1].selected = true; s.options[1].selected = false; say(s.selectedIndex)",
    );
    assert_eq!(out, "false|true|true|1|2|0");
}

/// Old pages write a part of themselves, and go on with it in the next line.
#[test]
fn what_a_script_writes_is_there_at_once() {
    let out = said(
        "",
        "<p>x</p><script>const q = s => document.querySelector(s);\
         document.write('<div id=w>one</div><script>window.n = 1; document.write(\"<i id=in>two</i>\")<\\/script><b id=end>');\
         const a = [q('#w').textContent, window.n, q('#in').textContent, q('#end').previousSibling === q('#in')];\
         document.write('three</b>'); a.push(q('#end').textContent, document.scripts.length)</script><p id=after>",
        "say(...a, $('#after').previousElementSibling.id)",
    );
    assert_eq!(out, "one|1|two|true|three|2|end");
    // One that writes itself does not go on for ever.
    let out = said(
        "",
        "<script>window.n = 0; window.f = () => { n++; document.write('<script>f()<\\/script>') }; f()</script>",
        "say(n)",
    );
    assert_eq!(out, "21");
}

/// And say what is to be done later as text.
#[test]
fn a_timer_takes_text() {
    let out = said(
        "",
        "",
        "window.say = say; setTimeout('say(1)', 0); setTimeout(undefined, 0);\
         window.i = setInterval('clearInterval(i); say(2)', 1)",
    );
    assert_eq!(out, "1|2");
}

/// A script that puts a list somewhere while the page is still read finds it there later.
#[test]
fn what_is_scrolled_before_the_page_is_whole_stays() {
    let out = said(
        "#s { height: 50px; overflow: auto } #s div { height: 500px }",
        "<div id=s><div></div></div><script>document.querySelector('#s').scrollTop = 30</script>",
        "say($('#s').scrollTop); requestAnimationFrame(() => setTimeout(() => say($('#s').scrollTop), 0))",
    );
    assert_eq!(out, "30|30");
}

/// The shapes of a drawing have no boxes, and a map or a seating plan is of nothing else.
#[test]
fn a_shape_of_a_drawing_is_where_it_is_drawn_and_takes_the_pointer_there() {
    let svg = "<svg id=s width=80 height=40 viewBox='0 0 40 20' style='display:block'><defs><rect id=d width=4 height=4 /></defs>\
        <g id=g><rect id=r x=2 y=2 width=6 height=6 /><path id=p d='M12 2h8' stroke=red stroke-width=2 fill=none />\
        <circle id=q cx=30 cy=5 r=3 pointer-events=none /><use id=u href='#d' x=30 y=10 />\
        <path id=h d='M2 10h8v8h-8zM4 12v4h4v-4z' /><rect id=o x=14 y=8 width=6 height=6 fill=none pointer-events=all />\
        <rect id=n x=22 y=8 width=4 height=4 fill=none /></g></svg>";
    let out = said(
        "",
        svg,
        "const at = (x, y) => document.elementFromPoint(x * 2, y * 2).id;\
         const box = id => { const b = $(id).getBoundingClientRect(); return [b.x, b.y, b.width, b.height].join() };\
         say(box('#r'), box('#p'), box('#u'), $('#g').getClientRects().length);\
         say([at(4, 4), at(14, 2), at(14, 4), at(30, 5), at(31, 11), at(3, 11), at(6, 14), at(17, 11), at(24, 10)].join());\
         say(css($('#o'), 'pointerEvents'), document.elementsFromPoint(8, 8).map(e => e.id || e.tagName).join())",
    );
    assert_eq!(
        out,
        "4,4,12,12|24,4,16,0|60,20,8,8|1|r,p,s,s,u,h,s,o,s|all|r,s,BODY,HTML"
    );
}

/// `<a id=here></a>` is what lists of contents lead to.
#[test]
fn what_has_nothing_in_it_is_somewhere_all_the_same() {
    let out = said(
        "p { font: 10px/20px monospace } #o { height: 10px }",
        "<p id=p>one <a id=a></a>two<br id=b></p><div id=o><span id=s></span></div><p>x <b id=i>y<br>z</b></p>",
        "const y = id => $(id).getBoundingClientRect(), mid = r => r.top > 0 && r.bottom < 20;\
         say(mid(y('#a')), y('#a').left > 0, y('#a').width, mid(y('#b')), y('#b').left > y('#a').left);\
         say(y('#s').top, $('#s').offsetTop, $('#i').getClientRects().length, $('#s').getClientRects().length);\
         const [one, two] = $('#i').getClientRects(); say(two.top - one.top, $('#i').offsetLeft === Math.round(one.left), two.left)",
    );
    assert_eq!(out, "true|true|0|true|true|20|20|2|1|20|true|0");
}

#[test]
fn all_that_is_at_a_point_is_told_front_first() {
    let out = said(
        "#a, #b { position: absolute; top: 0; left: 0; width: 20px; height: 20px } #b { width: 10px }\
         table { position: absolute; top: 30px; left: 0; border-spacing: 4px } td { padding: 4px }\
         #l { position: absolute; top: 70px; font: 10px/10px monospace } #k { padding: 5px }",
        "<div id=a></div><div id=b></div><table id=t><tr id=r><td id=c>x</table><div id=l>.<a id=k href=x>y</a></div>",
        "const at = (x, y) => document.elementsFromPoint(x, y).map(e => e.id || e.tagName).join();\
         say(at(5, 5), at(15, 5), at(8, 38), at(1, 31), at(-1, 5));\
         say($('#k').getBoundingClientRect().height > 15, at($('#k').getBoundingClientRect().left + 2, 68))",
    );
    assert_eq!(out, "b,a,HTML|a,HTML|c,t,HTML|t,HTML||true|k,HTML");
}

/// A menu that waits beside the page makes it no longer, and what sticks is where it is held.
#[test]
fn how_long_a_page_is_and_where_what_sticks_is() {
    let out = said(
        "#m { position: fixed; top: 900px; height: 900px; width: 5px } #h { position: sticky; top: 0; height: 10px }\
         #w { height: 400px }",
        "<div id=m></div><div style='height:20px'></div><div id=w><div id=h></div></div>",
        "const all = document.scrollingElement; say(all.scrollHeight); all.scrollTop = 50;\
         say($('#h').offsetTop, $('#h').getBoundingClientRect().top)",
    );
    assert_eq!(out, "420|50|0");
}

/// Scripts of shops look for a button by the words on it, as the reader sees them.
#[test]
fn the_text_of_an_element_is_as_it_is_seen() {
    let of = |css: &str, body: &str| {
        let script = "say(JSON.stringify($('#t').innerText).replaceAll(' ', '_'))";
        said(css, &format!("<div id=t>{body}</div>"), script)
    };
    let css = ".u { text-transform: uppercase } .c { text-transform: capitalize }\
        .l { white-space: pre-line } .i { display: inline-block } .h { visibility: hidden }";
    for (body, seen) in [
        ("<b class=u>Add to cart</b>", "ADD TO CART"),
        ("<b class=c>the reader's bag</b>", "The Reader's Bag"),
        ("a <input> b", "a  b"),
        ("<img> b", " b"),
        ("a <i class=i> b </i> c", "a b c"),
        ("<p class=l> one  two \n three </p>", "one two\nthree"),
        (
            "a<select>x<option>one<optgroup><option>two</select>b",
            "a\none\ntwo\nb",
        ),
        ("a<textarea>b</textarea><video>c</video>", "a"),
        (
            "a<svg><defs><text>b</text></defs><text>c</text></svg>",
            "ac",
        ),
        ("<details><summary>a</summary>b</details>", "a"),
        ("<details open><summary>a</summary>b</details>", "a\nb"),
        ("a<p class=h>b</p>c", "ac"),
        (
            "<table style='white-space:pre'> <tr> <td>a</td> <td>b</td> </tr> </table>",
            "a\tb",
        ),
        ("a<br> b <br>", "a\nb\n"),
    ] {
        let seen = format!("{seen:?}").replace(' ', "_");
        assert_eq!(of(css, body), seen, "{body}");
    }
}

/// A row that clicks the box in it hears that click as well.
#[test]
fn what_is_clicked_by_script_is_not_clicked_again_for_that() {
    let out = said(
        "",
        "<div id=row><input type=checkbox id=box></div>",
        "let n = 0; $('#row').onclick = () => { n++; $('#box').click() };\
         $('#row').click(); say(n, $('#box').checked);\
         say($('#box').dataset['not-one'], delete $('#box').dataset['not-one']);\
         $('#row').setAttribute('tabindex', ' 2.5'); say($('#row').tabIndex)",
    );
    assert_eq!(out, "2|true||true|2");
}
