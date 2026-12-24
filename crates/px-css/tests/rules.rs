//! The rules of a sheet as text.

use px_css::rules::{descriptors, media_of, rules_of};
use px_dom::rule::RuleKind;

#[test]
fn a_sheet_comes_apart_into_its_rules() {
    let css = "@import 'a.css' screen; @namespace svg url(http://s.test/); p , .a>b { color: RED; colour: red } \
               @media (min-width:10px) { i { margin: 0 1px } @supports (color:red) { u { top: 0 } } } \
               @layer x { a { left: 0 } } @layer y, z; q { color: red; &:hover { top: 0 } left: 0 } \
               @keyframes k { from { top: 0 } 50%, 60% { top: 1px } } @font-face { font-family: F; src: url(f.woff) } \
               nonsense } b { }";
    let all = rules_of(css, "https://a.test/s/m.css");
    let kinds: Vec<RuleKind> = all.iter().map(|r| r.kind).collect();
    use RuleKind::*;
    assert_eq!(
        kinds,
        [
            Import, Namespace, Style, Media, Layer, Other, Style, Keyframes, FontFace
        ]
    );
    let of = |i: usize| (all[i].head.as_str(), all[i].style.as_str());
    assert_eq!(of(0), ("a.css", "screen"));
    assert_eq!(of(1), ("svg", "http://s.test/"));
    assert_eq!(of(2), ("p, .a > b", "color: red;"));
    assert_eq!(of(3), ("(min-width: 10px)", ""));
    assert_eq!(all[3].rules[0].head, "i");
    assert_eq!(all[3].rules[0].style, "margin: 0px 1px;");
    assert_eq!(all[3].rules[1].head, "(color:red)");
    assert_eq!(all[3].rules[1].rules[0].head, "u");
    assert_eq!(of(4).0, "x");
    assert_eq!(all[5].text, "@layer y, z;");
    let nested: Vec<_> = all[6]
        .rules
        .iter()
        .map(|r| (r.kind, &*r.head, &*r.style))
        .collect();
    assert_eq!(
        nested,
        [(Style, "&:hover", "top: 0px;"), (Nested, "", "left: 0px;")]
    );
    assert_eq!(of(7).0, "k");
    let frames: Vec<_> = all[7].rules.iter().map(|r| (&*r.head, &*r.style)).collect();
    assert_eq!(frames, [("0%", "top: 0px;"), ("50%, 60%", "top: 1px;")]);
    assert_eq!(
        all[8].text,
        "@font-face { font-family: F; src: url(\"f.woff\"); }"
    );
}

#[test]
fn media_and_descriptors_are_lists() {
    assert_eq!(
        media_of("screen,(min-width:1px) and (max-width: 2px) , PRINT"),
        ["screen", "(min-width: 1px) and (max-width: 2px)", "print"]
    );
    let known = "not (prefers-reduced-motion), (min-width: -1px) and (color: 8), (scripting: none)";
    assert_eq!(
        media_of(known),
        known.split(", ").collect::<Vec<_>>(),
        "what was asked is told"
    );
    let rules = rules_of(
        "@media (PREFERS-reduced-motion:reduce) and (min-width:2px) { a { top: 1px } }",
        "about:x",
    );
    assert_eq!(
        &*rules[0].head,
        "(prefers-reduced-motion: reduce) and (min-width: 2px)"
    );
    assert_eq!(media_of(""), Vec::<String>::new());
    assert_eq!(media_of("("), ["not all"]);
    assert_eq!(media_of("a{} b"), ["not all"]);
    let all = descriptors("font-family: \"a;b\"; src: url(data:x;y) , local(b); ");
    let all: Vec<(&str, &str)> = all.iter().map(|(a, b)| (&**a, &**b)).collect();
    assert_eq!(
        all,
        [
            ("font-family", "\"a;b\""),
            ("src", "url(data:x;y) , local(b)")
        ]
    );
}
