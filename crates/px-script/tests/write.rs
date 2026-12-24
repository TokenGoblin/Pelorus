//! What typing does to a text that is edited in place, and what the page hears of it.

mod page;

use page::Page;
use px_script::{Deleted, Look, Writing};

/// Mark what is selected of `x` in its text: `|` is the caret, `[` the start and `]` the
/// end. And the way back.
const MARKS: &str = r"
const texts = () => { const w = document.createTreeWalker(x, 4), all = [];
  while (w.nextNode()) all.push(w.currentNode); return all };
const mark = html => { x.innerHTML = html.replace(/[|\[\]]/g, c => `<wbr class='${c}'>`);
  const at = c => { const w = [...x.getElementsByTagName('wbr')].find(w => w.className == c); if (!w) return null;
    const { previousSibling: p, nextSibling: n, parentNode: up } = w;
    const i = [...up.childNodes].indexOf(w); w.remove();
    if (p?.nodeType == 3 && n?.nodeType == 3) { const l = p.length; up.normalize(); return [p, l] }
    return p?.nodeType == 3 ? [p, p.length] : n?.nodeType == 3 ? [n, 0] : [up, i] };
  const c = at('|'); const a = c ?? at('['), b = c ?? at(']');
  const s = getSelection(); s.collapse(a[0], a[1]); if (b != a) s.extend(b[0], b[1]) };
const show = () => { const s = getSelection(); const r = s.getRangeAt(0).cloneRange();
  const put = (t, start) => { const c = r.cloneRange(); c.collapse(start);
    c.insertNode(document.createTextNode(t)) };
  const one = r.collapsed; put(one ? '|' : ']', false); if (!one) put('[', true);
  const html = x.innerHTML; return html.replaceAll('\u00a0', '_').replaceAll('&nbsp;', '_') };
";

struct Text {
    page: Page,
}

impl Text {
    fn new(html: &str) -> Text {
        Text::of("div contenteditable", html)
    }

    fn of(tag: &str, html: &str) -> Text {
        let name = tag.split(' ').next().unwrap_or("div");
        let mut page = Page::new(&format!("<{tag} id=x></{name}>"));
        page.run(MARKS);
        page.run(&format!("mark({html:?})"));
        Text { page }
    }

    fn write(mut self, all: &[Writing]) -> Text {
        for w in all {
            let x = self.page.find("x");
            self.page.host.write(x, w, false);
        }
        self
    }

    #[track_caller]
    fn is(mut self, want: &str) {
        assert_eq!(self.page.run("show()"), want);
        assert_eq!(self.page.host.uncaught_errors(), Vec::<String>::new());
    }
}

fn text(t: &str) -> Writing {
    Writing::Text(t.to_owned())
}

fn delete(what: Deleted) -> Writing {
    Writing::Delete { what, to: None }
}

#[test]
fn letters_go_where_the_caret_is() {
    let new = |html: &str, t: &str| Text::new(html).write(&[text(t)]);
    new("|", "a").is("a|");
    new("ab|cd", "x").is("abx|cd");
    new("<p>one</p><p>tw[o</p><p>thr]ee</p>", "X").is("<p>one</p><p>twX|ee</p>");
    new("<p>a<b>b|</b>c</p>", "x").is("<p>a<b>bx|</b>c</p>");
    new("<p>|<br></p>", "x").is("<p>x|</p>");
    new("a<br>|", "x").is("a<br>x|");
    new("[abc]", "x").is("x|");
    // A space that would not be seen is one that is.
    new("ab|", " ").is("ab_|");
    new("a|b", " ").is("a |b");
    new("|ab", " ").is("_|ab");
    let mut t = Text::new("|");
    for c in "a b  c d".chars() {
        t = t.write(&[text(&c.to_string())]);
    }
    t.is("a b_ c d|");
    new("a|z", "x\ny").is("<div>ax</div><div>y|z</div>");
}

#[test]
fn a_new_paragraph_is_like_the_last() {
    let new = |html: &str| Text::new(html).write(&[Writing::Paragraph]);
    new("|").is("<div><br></div><div>|<br></div>");
    new("ab|cd").is("<div>ab</div><div>|cd</div>");
    new("ab|").is("<div>ab</div><div>|<br></div>");
    new("one<p class=a id=b>ab|<i>cd</i></p>")
        .is("one<p class=\"a\" id=\"b\">ab</p><p class=\"a\"><i>|cd</i></p>");
    new("<p>a<b>b|c</b></p>").is("<p>a<b>b</b></p><p><b>|c</b></p>");
    new("<h2>head|</h2>").is("<h2>head</h2><div>|<br></div>");
    new("<h2>he|ad</h2>").is("<h2>he</h2><h2>|ad</h2>");
    new("<ul><li>a|</li></ul>").is("<ul><li>a</li><li>|<br></li></ul>");
    new("<ul><li>a</li><li>|<br></li></ul>z").is("<ul><li>a</li></ul><div>|<br></div>z");
    new("<ol><li>a</li><li>|<br></li><li>c</li></ol>")
        .is("<ol><li>a</li></ol><div>|<br></div><ol><li>c</li></ol>");
    let line = |html: &str| Text::new(html).write(&[Writing::Line]);
    line("ab|cd").is("ab<br>|cd");
    line("<p>ab|</p>").is("<p>ab<br>|<br></p>");
    // Where there can be no paragraph there are lines.
    Text::of("p contenteditable", "ab|")
        .write(&[Writing::Paragraph])
        .is("ab<br>|<br>");
    Text::of("div contenteditable=plaintext-only", "a|b")
        .write(&[Writing::Paragraph, Writing::Look(Look::Bold)])
        .is("a<br>|b");
}

#[test]
fn what_is_taken_away_leaves_one_paragraph() {
    let back = |html: &str, to: Option<&str>| {
        let t = Text::new(html);
        let to = to.map(|js| {
            // The child on each level, and the byte.
            let mut way: Vec<usize> = js.split(' ').map(|n| n.parse().unwrap_or(0)).collect();
            let at = way.pop().unwrap_or(0);
            let arena = t.page.arena.borrow();
            let x = t.page.find("x");
            let node = way.iter().fold(x, |n, i| {
                let kids = arena.children(n).unwrap_or_default();
                kids.get(*i).copied().unwrap_or(n)
            });
            (node, at)
        });
        let what = Deleted::Before;
        t.write(&[Writing::Delete { what, to }])
    };
    back("ab|c", Some("0 1")).is("a|c");
    back("<p>ab</p><p>|cd</p>", Some("0 0 2")).is("<p>ab|cd</p>");
    back("<p>ab</p><p>|<br></p>", Some("0 0 2")).is("<p>ab|</p>");
    back("ab<div>|cd</div>ef", Some("0 2")).is("ab|cdef");
    back("<div>ab</div>|cd<p>e</p>", Some("0 0 2")).is("<div>ab|cd</div><p>e</p>");
    back("<ul><li>a</li><li>|b</li></ul>", Some("0 0 0 1")).is("<ul><li>a|b</li></ul>");
    back("<p>a|</p>", Some("0 0 0")).is("<p>|<br></p>");
    back("a|", Some("0 0")).is("|");
    back("<p>x<b>a|</b>y</p>", Some("0 1 0 0")).is("<p>x|y</p>");
    // Nothing before it.
    back("|ab", None).is("|ab");
    // A picture goes as one, and so does what the page keeps whole.
    back("a<img>|b", Some("0 0")).is("a|b");
    back("a <i contenteditable=false>@you</i>|", Some("0 1")).is("a |");
    Text::new("a|<img>b")
        .write(&[delete(Deleted::After)])
        .is("a|b");
    Text::new("<p>a[b</p><p>c</p><p>d]e</p>")
        .write(&[delete(Deleted::Cut)])
        .is("<p>a|e</p>");
}

#[test]
fn words_look_so_and_do_not_any_more() {
    let bold = Writing::Look(Look::Bold);
    Text::new("a[b]c")
        .write(std::slice::from_ref(&bold))
        .is("a<b>[b]</b>c");
    Text::new("a[b]c")
        .write(&[bold.clone(), bold.clone()])
        .is("a[b]c");
    Text::new("<b>a[b]c</b>")
        .write(std::slice::from_ref(&bold))
        .is("<b>a</b>[b]<b>c</b>");
    Text::new("<strong>a<i>b[c</i></strong>d]")
        .write(std::slice::from_ref(&bold))
        .is("<strong>a<i>b[c</i></strong><b>d]</b>");
    Text::new("<p>a[b</p><p>c]d</p>")
        .write(&[Writing::Look(Look::Underline)])
        .is("<p>a<u>[b</u></p><p><u>c]</u>d</p>");
    Text::new("a|").write(&[bold, text("b")]).is("a<b>b|</b>");
}

#[test]
fn what_was_done_is_undone() {
    let (undo, redo) = (Writing::Undo, Writing::Redo);
    let typed = [text("b"), text("c"), Writing::Paragraph, text("d")];
    let new = || Text::new("a|").write(&typed);
    new().is("<div>abc</div><div>d|</div>");
    let u = |n: usize| new().write(&vec![undo.clone(); n]);
    u(1).is("<div>abc</div><div>|<br></div>");
    u(2).is("abc|");
    u(3).is("a|");
    u(9).is("a|");
    u(3).write(&[redo.clone(), redo.clone()])
        .is("<div>abc</div><div>|<br></div>");
    u(2).write(&[text("X"), redo]).is("abcX|");
    // What the page did meanwhile is not undone with it.
    let mut t = new();
    t.page.run("x.append('!')");
    t.write(&[undo]).is("<div>abc</div><div>d|</div>!");
}

#[test]
fn the_page_is_told_and_can_do_it_itself() {
    let mut t = Text::new("a[b]");
    t.page.run(
        "globalThis.said = []; x.addEventListener('beforeinput', e => { \
           const r = e.getTargetRanges()[0]; \
           said.push([e.type, e.inputType, e.data, e.cancelable, r.startOffset, r.endOffset, \
             e.dataTransfer?.getData('text/plain')].join()); \
           if (e.data == 'q') { e.preventDefault(); x.textContent = 'mine' } }); \
         x.addEventListener('input', e => said.push([e.type, e.inputType, e.data, e.cancelable, \
           x.textContent].join()))",
    );
    let mut t = t.write(&[text("z"), text("q"), Writing::Paste("p".to_owned())]);
    assert_eq!(
        t.page.run("said.join(' ')"),
        "beforeinput,insertText,z,true,1,2, input,insertText,z,false,az \
         beforeinput,insertText,q,true,2,2, \
         beforeinput,insertFromPaste,,true,0,0,p input,insertFromPaste,,false,pmine"
    );
}

#[test]
fn a_page_can_have_it_done() {
    let mut p = Page::new("<div id=x contenteditable></div><p id=y>no");
    p.run(MARKS);
    let out = p.run(
        "const did = [document.execCommand('bold'), document.queryCommandSupported('Bold'), \
           document.queryCommandSupported('foreColor'), document.queryCommandEnabled('bold')]; \
         mark('a[b]'); did.push(document.queryCommandEnabled('bold'), \
           document.execCommand('bold'), document.queryCommandState('bold'), \
           document.execCommand('insertHTML', false, '<i>c</i>d'), \
           document.execCommand('insertText', false, 'e'), document.execCommand('delete'), \
           x.isContentEditable, y.isContentEditable); did.join() + ' ' + show()",
    );
    assert_eq!(
        out,
        "false,true,false,false,true,true,true,true,true,true,true,false a<i>c</i>d|"
    );
}
