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
fn a_line_is_said_in_any_order() {
    let said = |text: &str| {
        let d = Declarations::parse(text);
        let of = |n: &str| d.get(n).0;
        (
            [
                of("-webkit-text-stroke-width"),
                of("-webkit-text-stroke-color"),
            ],
            [
                of("column-rule-width"),
                of("column-rule-style"),
                of("column-rule-color"),
            ],
        )
    };
    let (stroke, _) = said("-webkit-text-stroke: rgb(1 2 3 / 50%)  2px");
    assert_eq!(stroke, ["2px", "rgb(1 2 3 / 50%)"]);
    assert_eq!(said("-webkit-text-stroke:0").0, ["0px", "currentcolor"]);
    assert_eq!(
        said("-webkit-text-stroke: var(--w) var(--c)").0,
        ["var(--w)", "var(--c)"]
    );
    let (_, rule) = said("column-rule: solid #ccc");
    assert_eq!(rule, ["medium", "solid", "#ccc"]);
    let (_, rule) = said("-webkit-column-rule: 1px dotted");
    assert_eq!(rule, ["1px", "dotted", "currentcolor"]);
    assert_eq!(said("column-rule-width: thin").1[0], "thin");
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
        "text-wrap:nowrap",
        "text-wrap: balance",
        "accent-color: #123",
        "pointer-events: visiblePainted",
        "content: \"\\2192\" / \"Next\"",
        "-webkit-backdrop-filter: blur(2px)",
        "grid-template-rows: subgrid",
        "(grid-template-columns: subgrid [a] repeat(auto-fill, [b c]))",
        "grid-template: auto / SubGrid",
        "(text-wrap: balance) and (not (text-wrap: nothing))",
        "scroll-margin: 3px",
        "(container: x / inline-size)",
        "-webkit-text-stroke: 1px red",
        "column-rule: solid #ccc",
        "-webkit-mask-composite: xor, source-over",
        "text-anchor: middle",
        "marker: url(#a)",
        "marker-end: none",
    ] {
        assert!(supports(yes), "{yes}");
    }
    assert!(!supports("-webkit-line-clump:2"));
    // What stylo could read and nothing here does.
    for no in [
        "animation-timeline: scroll()",
        "(display: grid) and (Animation-Timeline: view())",
        "view-transition-name: a",
        "position-area: top",
        "offset-path: none",
        "text-orientation: upright",
    ] {
        assert!(!supports(no), "{no}");
        let name = no.split(':').next().unwrap().to_owned();
        assert!(!properties().contains(&name), "{name}");
    }
    assert!(!supports("-webkit-mask-composite: xorr"));
    assert!(!supports("not (text-wrap: balance)"));
    assert!(!supports("grid-template-rows: subgrids"));
    assert!(!supports("grid-template-rows: subgrid 1fr"));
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

#[test]
fn rules_in_a_container_query_are_read() {
    let of = |css: &str| {
        let rules = px_css::rules::rules_of(css, "about:blank");
        format!("{rules:?}")
    };
    let all = of("@container (width>1px){@media (width>2px){.a,.b:hover::before{color:red}}}");
    assert!(all.contains("Media"), "{all}");
    assert_eq!(all.matches(":where(:state(").count(), 2, "{all}");
    assert!(all.contains("::before"), "{all}");
    // What comes after it is no part of it, and what has no selectors is left alone.
    let all = of("@container x{@keyframes k{from{color:red}}}.z{color:red}");
    assert!(
        all.contains("Keyframe") && !all.contains(":where("),
        "{all}"
    );
    let all = of(".p{@container (width>1px){color:red;.q{color:red}}}");
    assert_eq!(all.matches("&:where(:state(").count(), 1, "{all}");
}

#[test]
fn units_of_a_container_come_back_as_they_were() {
    let d = Declarations::parse("width:10cqw;margin:-1.5cqi 2px;height:min(5cqmin,3px)");
    assert_eq!(d.get("width").0, "10cqw");
    assert!(d.text().contains("-1.5cqi 2px"), "{}", d.text());
    assert!(d.text().contains("min(5cqmin,3px)"), "{}", d.text());
    assert_eq!(Declarations::parse(&d.text()).text(), d.text());
}

#[test]
fn selectors_of_other_browsers_take_no_rule_with_them() {
    let of = |css: &str| format!("{:?}", px_css::rules::rules_of(css, "about:blank"));
    for kept in [
        "a::-webkit-search-cancel-button,a{color:red}",
        "::-webkit-scrollbar-thumb:vertical:hover,a{color:red}",
        "p::first-line,a{color:red}",
        "video:paused,a{color:red}",
        "@media all{::view-transition-old(root),a{color:red}}",
        "input::-webkit-input-placeholder{color:red}",
        "input::-webkit-slider-thumb:hover{color:red}",
        "input::-webkit-slider-runnable-track{color:red}",
        "progress::-webkit-progress-bar{color:red}",
        "progress::-moz-progress-bar{color:red}",
        ":-webkit-any(a,b){color:red}",
        "input:in-range,p:dir(rtl) b{color:red}",
        ".x\\:first-line{color:red}",
        "b{&::-webkit-details-marker,&:hover{color:red}}",
    ] {
        assert!(of(kept).contains("red"), "{kept}: {}", of(kept));
    }
    // What nobody has takes its rule with it as ever.
    assert!(!of("a::-moz-nothing,a{color:red}").contains("red"));
    assert!(of(".x\\:paused{color:red}").contains("x\\\\:paused"));
    assert!(supports("selector(a > b)") && !supports("selector(::nothing)"));
    assert!(supports("selector(::-webkit-scrollbar)"));
    assert!(of(".a::-webkit-scrollbar,.b > ::-webkit-scrollbar{width:0}").contains(".a, .b > *"));
}

#[test]
fn icons_with_words_for_those_who_hear_them_show() {
    let content = |css: &str| Declarations::parse(css).get("content").0;
    assert_eq!(
        content("content: \"a;/b\" / \"Next; page\"; color: red"),
        "\"a;/b\""
    );
    assert_eq!(content("content: attr(x) / \"\" !important"), "attr(x)");
    assert_eq!(content("content: \"a/b\""), "\"a/b\"");
    let d = Declarations::parse("content: var(--fa) / \"\"; color: red");
    assert_eq!(d.get("content").0, "var(--fa)");
    assert_eq!(d.get("color").0, "red");
}

#[test]
fn text_can_be_told_to_stay_on_one_line() {
    let d = Declarations::parse("text-wrap: nowrap");
    assert_eq!(d.get("text-wrap-mode").0, "nowrap");
    let d = Declarations::parse("text-wrap: balance");
    assert_eq!(d.get("text-wrap-style").0, "balance");
}

#[test]
fn what_takes_the_pointer_in_a_drawing_takes_it_anywhere() {
    let mut d = Declarations::parse("pointer-events: none; pointer-events: all; top: 0px");
    assert_eq!(d.get("pointer-events").0, "all");
    assert_eq!(d.text(), "pointer-events: all; top: 0px;");
    assert!(d.set("pointer-events", "visibleStroke", false));
    assert_eq!(d.get("pointer-events").0, "visibleStroke");
    assert!(d.set("pointer-events", "none", false));
    assert_eq!(d.get("pointer-events").0, "none");
    assert!(d.set("pointer-events", "auto", false));
    assert_eq!(d.get("pointer-events").0, "auto");
    d.remove("pointer-events");
    assert_eq!(d.text(), "top: 0px;");
    assert!(!d.set("pointer-events", "some", false));
}

#[test]
fn room_for_what_is_scrolled_to_can_be_said_in_short() {
    let four = |css: &str| {
        let d = Declarations::parse(css);
        ["top", "right", "bottom", "left"]
            .map(|s| d.get(&format!("scroll-margin-{s}")).0)
            .join(" ")
    };
    assert_eq!(four("scroll-margin: 1px"), "1px 1px 1px 1px");
    assert_eq!(four("scroll-margin: 1px 2px"), "1px 2px 1px 2px");
    assert_eq!(four("scroll-margin: 1px 2px 3px"), "1px 2px 3px 2px");
    assert_eq!(
        four("scroll-margin-block: calc(1px + 2px) 4px"),
        "calc(1px + 2px)  4px "
    );
    assert_eq!(four("scroll-margin-top: var(--a, 5px)"), "var(--a, 5px)   ");
}

/// Text whose line has the height that its font wants has a line of some height.
#[test]
fn the_height_of_a_line_is_a_unit() {
    let height = |css: &str| {
        let d = Declarations::parse(css);
        assert_eq!(d.names(), ["height"], "{css}");
    };
    height("height:1lh");
    height("height:calc(100% - 1.5LH)");
    height("height:max(-2rlh,3px)");
    assert!(supports("height:1lh"));
}

#[test]
fn the_lines_of_the_grid_around_are_written_as_they_were() {
    for text in [
        "grid-template-rows: subgrid;",
        "grid-template-columns: subgrid [a] [b c];",
        "grid-template-columns: subgrid repeat(auto-fill, [x]);",
    ] {
        assert_eq!(Declarations::parse(text).text(), text);
    }
}

#[test]
fn names_from_before_a_size_had_one_are_read() {
    let d = Declarations::parse(
        "min-width: -webkit-fit-content; height: -moz-max-content !important; \
         -webkit-margin-start: 3px; -webkit-padding-end: 4px",
    );
    assert_eq!(d.get("min-width").0, "fit-content");
    assert_eq!(d.get("height"), ("max-content".to_owned(), true));
    assert_eq!(d.get("margin-inline-start").0, "3px");
    assert_eq!(d.get("padding-inline-end").0, "4px");
}

#[test]
fn a_filter_of_a_drawing_is_named() {
    let mut d = Declarations::parse("filter: url(#a) blur(2px); color: red");
    assert_eq!(d.names(), ["filter", "color"]);
    assert_eq!(d.text(), "filter: url(#a) blur(2px); color: red;");
    assert!(d.set("filter", "none", false));
    assert_eq!(d.get("filter").0, "none");
    assert!(d.set("filter", "url('#b')", false));
    assert_eq!(d.get("filter").0, "url('#b')");
    assert!(d.set("filter", "blur(1px)", false));
    assert_eq!(d.text(), "filter: blur(1px); color: red;");
    assert!(supports("(filter: url(#a))"));
    assert!(supports(
        "(flood-color: red) and (color-interpolation-filters: sRGB)"
    ));
    assert!(!supports("(backdrop-filter: url(#a))"));
}
