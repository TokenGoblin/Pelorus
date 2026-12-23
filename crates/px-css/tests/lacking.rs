//! Properties that stylo's Servo half lacks and this engine has.

use px_css::script::{Declarations, properties, supports};

#[test]
fn script_sees_the_names_that_the_page_wrote() {
    let text = "display:-webkit-box; -webkit-line-clamp: 2 ;-WebKit-Box-Orient:vertical;\
                color:red";
    let mut d = Declarations::parse(text);
    assert_eq!(d.get("-webkit-line-clamp"), ("2".into(), false));
    assert_eq!(d.get("-webkit-box-orient").0, "vertical");
    assert_eq!(d.get("display").0, "flow-root");
    assert_eq!(
        d.text(),
        "display: flow-root; -webkit-line-clamp: 2; -webkit-box-orient: vertical; color: red;"
    );
    assert!(d.names().contains(&"-webkit-line-clamp".to_owned()));
    assert!(d.set("-webkit-line-clamp", "3", true));
    assert_eq!(d.get("-webkit-line-clamp"), ("3".into(), true));
    d.remove("-webkit-line-clamp");
    assert_eq!(d.get("-webkit-line-clamp").0, "");
    assert!(d.set("word-break", "break-word", false));
    assert_eq!(d.get("overflow-wrap").0, "anywhere");
    assert!(properties().contains(&"-webkit-text-fill-color".to_owned()));
}

#[test]
fn a_page_can_ask_for_them() {
    for yes in [
        "-webkit-line-clamp:2",
        "(-webkit-line-clamp:2) and (display:-webkit-box)",
        "not (display:-webkit-nothing)",
        "position:-webkit-sticky",
        "(-webkit-text-fill-color: red)",
        "word-break:break-word",
    ] {
        assert!(supports(yes), "{yes}");
    }
    assert!(!supports("-webkit-line-clump:2"));
}

#[test]
fn what_only_looks_like_a_declaration_is_left_alone() {
    let same = [
        "a{content:\"{-webkit-line-clamp:2\"}",
        "/*{-webkit-line-clamp:2}*/a{color:red}",
        "a{background:url(x;-webkit-line-clamp:2)}",
        ".-webkit-line-clamp:hover{color:red}",
        "a{--display:-webkit-box;xdisplay:-webkit-box}",
        "a{color:red",
        "a{content:'",
        "/*",
        "a{background:url(",
        "\u{e9}{color:red}",
    ];
    for css in same {
        let rules = px_css::rules::rules_of(css, "about:blank");
        let all = format!("{rules:?}");
        assert!(!all.contains("flow-root"), "{css} {all}");
    }
    let d = Declarations::parse("background:url(x;-webkit-line-clamp:2)");
    assert_eq!(d.get("-webkit-line-clamp").0, "");
    let rules = px_css::rules::rules_of(".-webkit-line-clamp:hover{color:red}", "about:blank");
    assert_eq!(rules[0].head, ".-webkit-line-clamp:hover");
    let rules = px_css::rules::rules_of("a{-webkit-line-clamp:2;color:red}", "about:blank");
    assert_eq!(rules[0].style, "-webkit-line-clamp: 2; color: red;");
}
