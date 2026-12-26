//! `background-attachment: local` and `background-clip: text`, by themselves and in
//! `background`.

use px_css::script::{Declarations, supports};

/// What a script is told of both properties, in text that says this.
fn said(css: &str) -> [String; 2] {
    let d = Declarations::parse(css);
    ["background-attachment", "background-clip"].map(|n| d.get(n).0)
}

#[test]
fn the_words_that_stylo_lacks_are_said_as_they_were_written() {
    for (css, attached, clipped) in [
        ("background-attachment: local", "local", ""),
        (
            "background-attachment:LOCAL, scroll ,fixed,local",
            "local, scroll, fixed, local",
            "",
        ),
        ("-webkit-background-clip: text", "", "text"),
        (
            "background-clip: padding-box, text",
            "",
            "padding-box, text",
        ),
        ("background: green local", "local", "border-box"),
        (
            "background: linear-gradient(red, blue) text",
            "scroll",
            "text",
        ),
        (
            "background: url(text.png) local padding-box, linear-gradient(red, blue) fixed text, red",
            "local, fixed, scroll",
            "padding-box, text, border-box",
        ),
        // What is said later takes their place.
        (
            "background-clip: text; background: red",
            "scroll",
            "border-box",
        ),
        (
            "background: local text; background-clip: content-box",
            "local",
            "content-box",
        ),
        // These are not the words.
        (
            "background-clip: texts; background: url(local.png)",
            "scroll",
            "border-box",
        ),
    ] {
        assert_eq!(said(css), [attached, clipped], "{css}");
    }
    let mut d = Declarations::parse("background: red text !important; background: blue");
    assert_eq!(d.get("background-clip"), ("text".into(), true));
    assert_eq!(d.get("background-color"), ("red".into(), true));
    assert!(d.set("background-attachment", "local", false));
    assert_eq!(
        Declarations::parse("background-attachment: local").text(),
        "background-attachment: local;"
    );
    for yes in [
        "background-attachment: local",
        "(background: red local) and (background-clip: text)",
    ] {
        assert!(supports(yes), "{yes}");
    }
    assert!(!supports("background-attachment: nearby"));
}
