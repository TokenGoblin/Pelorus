//! A document is laid out the same whatever was laid out before it, though what was
//! measured for the last one is used again.

use px_layout::block::layout_document_in;
use px_layout::fragment::FragmentTree;
use px_layout::geom::px;

fn lay_out(body: &str) -> FragmentTree {
    let dom = px_dom::parse(&format!("<!DOCTYPE html>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(
        "html, body, div, p { display: block; margin: 0 }
         .row { display: flex; gap: 8px } .fit { width: fit-content }
         .grid { display: grid; grid-template-columns: auto 1fr }
         .in { display: inline-block; padding: 0 7px } .big { font-size: 29px }
         .rel { position: relative } i { position: absolute; top: 2px; right: -4px; padding: 5% }
         .narrow { width: 90px } b { font-weight: bold; padding: 0 3px }",
        "https://example.invalid/a.css",
    );
    let root = engine.style_root_for(&dom.arena);
    engine.resolve(&dom.arena, &root).expect("a root element");
    layout_document_in(&dom.arena, &root, px(800), Some(px(600))).expect("a page")
}

/// Laid out by a thread that has laid out nothing yet.
fn fresh(body: &str) -> FragmentTree {
    let body = body.to_owned();
    std::thread::spawn(move || lay_out(&body))
        .join()
        .expect("a page")
}

const PAGES: [&str; 12] = [
    "<div class=row><p>One two three</p><p class=narrow>One two three four five</p></div>",
    // The same words in another width, size, wrapper and order.
    "<div class='row narrow'><p>One two three</p><p>One two three four five</p></div>",
    "<div class=big><p>One two three</p></div><p>One two three</p>",
    "<p>One <b>two</b> three</p><p>One two <b>three</b></p><p>One two three</p>",
    "<div class=fit><div class=row><div class=fit><p>One <span class=in>two</span> three</p>
     </div><p>four</p></div></div>",
    "<div class=fit><div class=row><div class=fit><p>One <span class='in big'>two</span> three</p>
     </div><p>four</p></div></div>",
    "<div class=grid><p>One two</p><p>\u{5d0}\u{5d1} One \u{5d2}</p><p>three</p></div>",
    "<div class=grid><p dir=rtl>One two</p><p>\u{5d0}\u{5d1} One \u{5d2}</p><p>three</p></div>",
    "<table class=fit><tr><td>One two</td><td>three</td></tr></table>One two",
    "<p>One <a class=rel>two<i>3</i></a> three</p><p>One two <a class=rel><i>4</i></a></p>",
    "<p>One <a class=rel>two four<i>3</i></a> three</p><div class=row><a class=rel>x<p>One two
     three<i>5</i></p></a></div>",
    "<p>One <a class=rel>two<i>31</i></a> three</p><a class=rel>x<p>One<i>5</i></p></a>",
];

#[test]
fn what_came_before_changes_nothing() {
    let alone: Vec<FragmentTree> = PAGES.iter().map(|p| fresh(p)).collect();
    for i in 0..PAGES.len() {
        for j in 0..PAGES.len() {
            for k in [i, j, i] {
                assert!(
                    lay_out(PAGES[k]) == alone[k],
                    "page {k} came out differently after {i} and {j}"
                );
            }
        }
    }
}

#[test]
fn boxes_as_wide_as_their_content_nest_deeply() {
    let deep = |n: usize| {
        let open = "<div class='row fit'><div class=grid><div class=fit>".repeat(n);
        format!("{open}One two{}", "</div></div></div>".repeat(n))
    };
    let tree = lay_out(&deep(120));
    assert!(tree.in_layout_order().len() > 360);
}
