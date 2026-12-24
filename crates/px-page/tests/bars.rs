//! Boxes that scroll and do not show it.

use px_page::page::{Resources, layout};

/// How many scrollbars the box of a page shows, which scrolls.
fn bars(css: &str) -> usize {
    let page = format!(
        "<!doctype html><style>body{{margin:0}}div{{overflow:auto;width:100px;height:100px}}p{{width:900px}}\
         {css}</style><div class=a><p>text</div>"
    );
    let laid = layout(&page, &Resources::default(), 400, 400).expect("laid out");
    // Along the bottom of the box.
    let at = |x| {
        laid.bar_at(
            (x, 96),
            &px_layout::scroll::Positions::default(),
            (400, 400),
        )
    };
    usize::from((0..100).any(|x| at(x).is_some()))
}

#[test]
fn a_box_can_do_without_its_scrollbars() {
    assert_eq!(bars(""), 1);
    assert_eq!(bars(".a{scrollbar-width:none}"), 0);
    assert_eq!(bars(".a::-webkit-scrollbar{display:none}"), 0);
    assert_eq!(bars("::-webkit-scrollbar{width:0;height:0}"), 0);
    assert_eq!(bars("@media print{.a::-webkit-scrollbar{display:none}}"), 1);
    assert_eq!(bars(".a::-webkit-scrollbar{width:8px}"), 1);
    // The later one counts.
    let css = ".a::-webkit-scrollbar{display:none}.a{scrollbar-width:thin}";
    assert_eq!(bars(css), 1);
}

#[test]
fn a_page_says_what_they_are_drawn_in() {
    let color = |css: &str| {
        let page = format!(
            "<!doctype html><style>body{{margin:0}}div{{overflow:auto;width:100px;height:100px}}\
             p{{width:900px}}{css}</style><div class=a><p>text</div>"
        );
        let laid = layout(&page, &Resources::default(), 400, 400).expect("laid out");
        let none = px_layout::scroll::Positions::default();
        let bar = laid.bar_at((5, 96), &none, (400, 400)).expect("a bar");
        let c = bar.color;
        [c.r, c.g, c.b, c.a]
    };
    let ours = color("");
    assert_eq!(color(".a{scrollbar-color:auto}"), ours);
    assert_eq!(color(".a{scrollbar-color:red blue}"), [255, 0, 0, 255]);
    assert_eq!(color("body{scrollbar-color:red blue}"), [255, 0, 0, 255]);
    // One that is not seen can still be taken hold of.
    let clear = "body{--t:rgba(0, 0, 0, 0)}.a{scrollbar-color:var(--t) var(--t)}";
    assert_eq!(color(clear), [0; 4]);
}

#[test]
fn a_fixed_background_stays_in_the_window() {
    let page = "<!doctype html><style>body{margin:0;height:4000px;\
         background:#fff linear-gradient(#f00 50%,#00f 50%) fixed}</style>";
    let laid = layout(page, &Resources::default(), 100, 200).expect("laid out");
    for down in [0, 1500] {
        let at = px_layout::scroll::Positions {
            document: (0, down),
            ..Default::default()
        };
        let drawn = laid.render(&at, 100, 200).expect("drawn");
        assert_eq!(drawn.pixel(50, 40), Some([255, 0, 0, 255]), "{down}");
        assert_eq!(drawn.pixel(50, 160), Some([0, 0, 255, 255]), "{down}");
    }
}
