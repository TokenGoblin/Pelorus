//! Lengths that are given in letters, and how large the letters are of a page that says
//! nothing.

use px_page::page::{Resources, layout};

/// How high a page is with one paragraph like this in it.
fn high(css: &str) -> i32 {
    let page = format!("<!doctype html><style>*{{margin:0;padding:0}}p{{{css}}}</style><p>");
    let laid = layout(&page, &Resources::default(), 400, 10).expect("laid out");
    laid.height
}

/// The letters of Ahem are as wide as they are high, and stand 0.8 of that above the line.
#[test]
fn a_length_in_letters_goes_by_the_font() {
    let ahem = |height: &str| high(&format!("font:20px Ahem;height:{height}"));
    assert_eq!(ahem("5ch"), 100);
    assert_eq!(ahem("5ex"), 80);
    assert_eq!(ahem("5cap"), 80);
    assert_eq!(ahem("calc(2ch + 1em)"), 60);
    // Those of others are narrower, each in its own way.
    assert!((110..118).contains(&high("font:20px Noto Sans;height:10ch")));
}

#[test]
fn a_page_that_names_no_size_has_its_code_smaller() {
    let em = |css: &str| high(&format!("height:10em;{css}"));
    assert_eq!(em(""), 160);
    assert_eq!(em("font-family:sans-serif"), 160);
    assert_eq!(em("font-family:monospace"), 130);
    // As pages have it that want none of that.
    assert_eq!(em("font-family:monospace,monospace"), 160);
    assert_eq!(em("font-family:Menlo,monospace"), 160);
    assert_eq!(em("font-family:monospace;font-size:20px"), 200);
    assert_eq!(em("font-family:monospace;font-size:large"), 160);
}
