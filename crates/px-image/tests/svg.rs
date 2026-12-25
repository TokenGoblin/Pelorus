//! Static SVG rendering: exact pixels on small documents, the safety rules
//! (nothing is loaded, run or expanded), and hostile input.
#![cfg(test)]

mod common;
use common::*;
use px_image::svg::{Document, Lettering, Letters, Step, Written, decode as svg_decode};
use px_image::{DecodeError, Decoded, Format, Image, Limits, decode, sniff};

const NS: &str = "xmlns='http://www.w3.org/2000/svg'";

fn render(svg: &str) -> Image {
    svg_decode(svg.as_bytes(), &Limits::DEFAULT).unwrap()
}

fn px(img: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    [
        img.rgba[i],
        img.rgba[i + 1],
        img.rgba[i + 2],
        img.rgba[i + 3],
    ]
}

#[test]
fn sniffed_and_decoded_through_the_common_entry_point() {
    let s =
        format!("<svg {NS} width='8' height='4'><rect width='8' height='4' fill='#0f0'/></svg>");
    assert_eq!(sniff(s.as_bytes()), Some(Format::Svg));
    match decode(s.as_bytes(), &Limits::DEFAULT).unwrap() {
        Decoded::Still(i) => {
            assert_eq!((i.width, i.height), (8, 4));
            assert_eq!(px(&i, 3, 2), [0, 255, 0, 255]);
        }
        Decoded::Animated(_) => panic!("svg is a still"),
    }
    // Other formats and plain text are not SVG.
    assert_eq!(sniff(b"<html><body>hello</body></html>"), None);
    assert_eq!(sniff(b"hello <svg>"), None);
    assert_eq!(
        sniff(b"\xEF\xBB\xBF\n <?xml version='1.0'?><svg/>"),
        Some(Format::Svg)
    );
}

#[test]
fn pixel_aligned_shapes_are_exact() {
    let img = render(&format!(
        "<svg {NS} width='10' height='10'><rect x='2' y='2' width='4' height='4' fill='red'/></svg>"
    ));
    assert_eq!(px(&img, 1, 1), [0, 0, 0, 0]);
    assert_eq!(px(&img, 2, 2), [255, 0, 0, 255]);
    assert_eq!(px(&img, 5, 5), [255, 0, 0, 255]);
    assert_eq!(px(&img, 6, 6), [0, 0, 0, 0]);
}

#[test]
fn edges_are_anti_aliased_by_coverage() {
    // Half a pixel in from the left: the first column is half covered.
    let img = render(&format!(
        "<svg {NS} width='4' height='2'><rect x='0.5' width='3' height='2' fill='#000'/></svg>"
    ));
    assert_eq!(px(&img, 0, 0), [0, 0, 0, 128]);
    assert_eq!(px(&img, 1, 0), [0, 0, 0, 255]);
    assert_eq!(px(&img, 3, 0), [0, 0, 0, 128]);
}

#[test]
fn view_box_and_aspect_ratio_place_the_picture() {
    // 10x10 box in a 20x10 image: meet, centred, so x runs 5..15.
    let img = render(&format!(
        "<svg {NS} width='20' height='10' viewBox='0 0 10 10'><rect width='10' height='10'/></svg>"
    ));
    assert_eq!(px(&img, 4, 5)[3], 0);
    assert_eq!(px(&img, 5, 5)[3], 255);
    assert_eq!(px(&img, 14, 5)[3], 255);
    assert_eq!(px(&img, 15, 5)[3], 0);
    let img = render(&format!(
        "<svg {NS} width='20' height='10' viewBox='0 0 10 10' preserveAspectRatio='none'><rect width='10' height='10'/></svg>"
    ));
    assert_eq!(px(&img, 0, 0)[3], 255);
    assert_eq!(px(&img, 19, 9)[3], 255);
}

#[test]
fn intrinsic_size_rules() {
    let size = |attrs: &str| {
        Document::parse(format!("<svg {NS} {attrs}/>").as_bytes())
            .unwrap()
            .intrinsic_size()
    };
    assert_eq!(size("width='40' height='30'"), (40, 30));
    assert_eq!(size("width='1in' height='0.5in'"), (96, 48));
    assert_eq!(size("viewBox='0 0 10 10'"), (150, 150));
    assert_eq!(size("viewBox='0 0 20 5'"), (300, 75));
    assert_eq!(size("width='60' viewBox='0 0 20 10'"), (60, 30));
    assert_eq!(size("height='60' viewBox='0 0 20 10'"), (120, 60));
    assert_eq!(size(""), (300, 150));
    assert_eq!(size("width='50%' height='50%'"), (300, 150));
}

#[test]
fn fill_stroke_opacity_and_current_color() {
    let img = render(&format!(
        "<svg {NS} width='6' height='6'><rect width='6' height='6' fill='#f00' fill-opacity='0.5'/></svg>"
    ));
    assert_eq!(px(&img, 3, 3), [255, 0, 0, 128]);
    // Group opacity composites once, not per shape: overlapping children of an
    // opacity group do not show through each other.
    let img = render(&format!(
        "<svg {NS} width='6' height='6'><g opacity='0.5'><rect width='6' height='6' fill='#000'/><rect width='6' height='6' fill='#fff'/></g></svg>"
    ));
    assert_eq!(px(&img, 3, 3), [255, 255, 255, 128]);
    // currentColor is whatever the embedder says.
    let doc = Document::parse(
        format!(
            "<svg {NS} width='2' height='2'><rect width='2' height='2' fill='currentColor'/></svg>"
        )
        .as_bytes(),
    )
    .unwrap();
    let img = doc
        .render(2, 2, [10, 20, 30, 255], &Limits::DEFAULT)
        .unwrap();
    assert_eq!(px(&img, 1, 1), [10, 20, 30, 255]);
    // A stroke is centred on the edge.
    let img = render(&format!(
        "<svg {NS} width='10' height='10'><rect x='2' y='2' width='6' height='6' fill='none' stroke='#00f' stroke-width='2'/></svg>"
    ));
    assert_eq!(px(&img, 1, 5), [0, 0, 255, 255]);
    assert_eq!(px(&img, 2, 5), [0, 0, 255, 255]);
    assert_eq!(px(&img, 3, 5), [0, 0, 0, 0]);
    assert_eq!(px(&img, 5, 5), [0, 0, 0, 0]);
}

#[test]
fn fill_rules() {
    let d = "M0 0 H8 V8 H0 Z M2 2 H6 V6 H2 Z";
    let nz = render(&format!(
        "<svg {NS} width='8' height='8'><path d='{d}'/></svg>"
    ));
    let eo = render(&format!(
        "<svg {NS} width='8' height='8'><path d='{d}' fill-rule='evenodd'/></svg>"
    ));
    assert_eq!(px(&nz, 4, 4)[3], 255);
    assert_eq!(px(&eo, 4, 4)[3], 0);
    assert_eq!(px(&eo, 1, 1)[3], 255);
}

#[test]
fn gradients_run_from_first_to_last_stop() {
    let img = render(&format!(
        "<svg {NS} width='100' height='2'><defs><linearGradient id='g'><stop offset='0' stop-color='#000'/><stop offset='1' stop-color='#fff'/></linearGradient></defs>\
         <rect width='100' height='2' fill='url(#g)'/></svg>"
    ));
    let (a, b, c) = (px(&img, 0, 0)[0], px(&img, 50, 0)[0], px(&img, 99, 0)[0]);
    assert!(a < 5 && c > 250, "{a} {c}");
    assert!((120..136).contains(&b), "{b}");
    // A gradient that points at itself, or at nothing, is not a crash.
    let img = render(&format!(
        "<svg {NS} width='4' height='4'><linearGradient id='a' href='#b'/><linearGradient id='b' href='#a'/>\
         <rect width='4' height='4' fill='url(#a) #0f0'/><rect width='2' height='2' fill='url(#missing)'/></svg>"
    ));
    assert_eq!(px(&img, 3, 3), [0, 255, 0, 255]);
    assert_eq!(px(&img, 0, 0), [0, 255, 0, 255]);
}

#[test]
fn use_clip_and_style_work_inside_the_document() {
    let img = render(&format!(
        "<svg {NS} width='10' height='4'><style>.c {{ fill: #f00 }}</style><defs><rect id='r' class='c' width='4' height='4'/>\
         <clipPath id='k'><rect width='2' height='4'/></clipPath></defs>\
         <use href='#r' x='0'/><use href='#r' transform='translate(6 0)' clip-path='url(#k)'/></svg>"
    ));
    assert_eq!(px(&img, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&img, 6, 1), [255, 0, 0, 255]);
    assert_eq!(px(&img, 7, 1), [255, 0, 0, 255]);
    assert_eq!(px(&img, 8, 1), [0, 0, 0, 0]);
}

#[test]
fn rendering_is_deterministic_and_size_independent_of_state() {
    let src = include_str!("../../../tests/render/pages/img/paths.svg");
    let doc = Document::parse(src.as_bytes()).unwrap();
    let a = doc
        .render(200, 160, [0, 0, 0, 255], &Limits::DEFAULT)
        .unwrap();
    let b = doc
        .render(200, 160, [0, 0, 0, 255], &Limits::DEFAULT)
        .unwrap();
    assert_eq!(a, b);
    let c = Document::parse(src.as_bytes())
        .unwrap()
        .render(200, 160, [0, 0, 0, 255], &Limits::DEFAULT)
        .unwrap();
    assert_eq!(a, c);
    // Scaled renders are valid too.
    let big = doc
        .render(400, 320, [0, 0, 0, 255], &Limits::DEFAULT)
        .unwrap();
    assert_eq!(big.rgba.len(), 400 * 320 * 4);
}

// -- safety -------------------------------------------------------------------

#[test]
fn nothing_external_is_ever_drawn_or_followed() {
    let plain = render(&format!(
        "<svg {NS} width='20' height='20'><rect width='5' height='5'/></svg>"
    ));
    let with_junk = render(&format!(
        "<svg {NS} xmlns:xlink='http://www.w3.org/1999/xlink' width='20' height='20' onload='x()'>\
         <script>boom()</script><image href='http://evil.test/a.png' width='20' height='20'/>\
         <image xlink:href='data:image/png;base64,AAAA' width='20' height='20'/>\
         <foreignObject width='20' height='20'><div xmlns='http://www.w3.org/1999/xhtml'>x</div></foreignObject>\
         <use href='http://evil.test/a.svg#p'/><use xlink:href='file:///etc/passwd#p'/>\
         <animate attributeName='width' to='20'/><set attributeName='fill' to='red'/>\
         <rect width='5' height='5' onclick='x()' fill='url(http://evil.test/p.svg#g)' style='stroke: url(\"//evil.test/#s\")'/></svg>"
    ));
    // The only difference is the rect's fill: an external paint reference with
    // no fallback paints nothing, so the rect disappears; everything else is
    // inert. No alpha anywhere else.
    assert!(with_junk.rgba.chunks(4).all(|p| p[3] == 0));
    assert!(plain.rgba.chunks(4).any(|p| p[3] != 0));
    // `@import` and external `url()` in a stylesheet do nothing.
    let img = render(&format!(
        "<svg {NS} width='4' height='4'><style>@import url(http://evil.test/x.css); rect {{ fill: #0f0; background: url(http://evil.test/y.png) }}</style><rect width='4' height='4'/></svg>"
    ));
    assert_eq!(px(&img, 2, 2), [0, 255, 0, 255]);
}

#[test]
fn entities_are_not_expanded() {
    let bomb = "<?xml version='1.0'?><!DOCTYPE svg [<!ENTITY a 'aaaaaaaaaa'><!ENTITY b '&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;'>\
        <!ENTITY c '&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;'><!ENTITY d '&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;'>]>\
        <svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'><desc>&d;</desc></svg>";
    assert!(matches!(
        svg_decode(bomb.as_bytes(), &Limits::DEFAULT),
        Err(DecodeError::Malformed(_))
    ));
    let xxe = "<!DOCTYPE svg [<!ENTITY x SYSTEM 'file:///etc/passwd'>]>\
        <svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'><title>&x;</title></svg>";
    assert!(svg_decode(xxe.as_bytes(), &Limits::DEFAULT).is_err());
    // The doctype alone is skipped.
    let ok = "<!DOCTYPE svg PUBLIC '-//W3C//DTD SVG 1.1//EN' 'http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd'>\
        <svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'/>";
    assert!(svg_decode(ok.as_bytes(), &Limits::DEFAULT).is_ok());
}

#[test]
fn use_bombs_cycles_and_depth_are_bounded() {
    // Exponential use tree: 10^6 leaves.
    let mut s =
        format!("<svg {NS} width='4' height='4'><defs><rect id='l0' width='1' height='1'/>");
    for i in 1..=6 {
        s.push_str(&format!("<g id='l{i}'>"));
        for _ in 0..10 {
            s.push_str(&format!("<use href='#l{}'/>", i - 1));
        }
        s.push_str("</g>");
    }
    s.push_str("</defs><use href='#l6'/></svg>");
    assert!(matches!(
        svg_decode(s.as_bytes(), &Limits::DEFAULT),
        Err(DecodeError::LimitExceeded(_))
    ));
    // A use of its own ancestor, and mutually recursive uses, draw nothing.
    let cyc = format!(
        "<svg {NS} width='4' height='4'><g id='a'><use href='#a'/></g><g id='x'><use href='#y'/></g><g id='y'><use href='#x'/></g><use href='#x'/></svg>"
    );
    let img = render(&cyc);
    assert!(img.rgba.iter().all(|b| *b == 0));
    // Nesting deeper than the cap is refused at parse time, not by the stack.
    let deep = format!(
        "<svg {NS}>{}{}</svg>",
        "<g>".repeat(5000),
        "</g>".repeat(5000)
    );
    assert!(svg_decode(deep.as_bytes(), &Limits::DEFAULT).is_err());
}

#[test]
fn absurd_sizes_and_numbers_are_limits_not_panics() {
    let huge = format!("<svg {NS} width='100000' height='100000'/>");
    assert!(matches!(
        svg_decode(huge.as_bytes(), &Limits::DEFAULT),
        Err(DecodeError::LimitExceeded(_) | DecodeError::BadDimensions)
    ));
    let nan = format!(
        "<svg {NS} width='4' height='4' viewBox='0 0 1e999 -1e999'><rect width='1e308' height='-5' x='1e-999' rx='9e99'/>\
         <circle r='1e999' cx='1e999' stroke='red' stroke-width='1e999'/><path d='M1e999 1e999 L-1e999 5e99 A1e99 1e-99 1e99 1 1 1e99 1e99 Z' stroke='#000' stroke-width='1e40' stroke-dasharray='1e-9'/></svg>"
    );
    let _ = svg_decode(nan.as_bytes(), &Limits::DEFAULT);
    // A dash pattern that would cut a line into millions of pieces.
    let dash = format!(
        "<svg {NS} width='10' height='10'><path d='M0 5 H1000000' stroke='#000' stroke-dasharray='0.01 0.01'/></svg>"
    );
    assert!(svg_decode(dash.as_bytes(), &Limits::DEFAULT).is_err());
    // A transform that is not invertible must not break a gradient.
    let sing = format!(
        "<svg {NS} width='4' height='4'><linearGradient id='g' gradientTransform='scale(0)'><stop offset='0' stop-color='red'/><stop offset='1'/></linearGradient><rect width='4' height='4' fill='url(#g)'/></svg>"
    );
    assert!(svg_decode(sing.as_bytes(), &Limits::DEFAULT).is_ok());
    // The budget caps the canvas.
    let doc = Document::parse(format!("<svg {NS} width='100' height='100'/>").as_bytes()).unwrap();
    let tiny = Limits {
        max_pixels: 99,
        max_frames: 1,
        max_total_bytes: 1 << 20,
    };
    assert!(doc.render(100, 100, [0; 4], &tiny).is_err());
    let small_mem = Limits {
        max_pixels: 1 << 20,
        max_frames: 1,
        max_total_bytes: 1000,
    };
    assert!(doc.render(100, 100, [0; 4], &small_mem).is_err());
}

fn as_decoded(data: &[u8], limits: &Limits) -> Result<Decoded, DecodeError> {
    svg_decode(data, limits).map(Decoded::Still)
}

#[test]
fn hostile_battery_over_the_render_fixtures() {
    for (name, data) in [
        (
            "badge",
            &include_bytes!("../../../tests/render/pages/img/badge.svg")[..],
        ),
        (
            "chart",
            include_bytes!("../../../tests/render/pages/img/chart.svg"),
        ),
        (
            "paths",
            include_bytes!("../../../tests/render/pages/img/paths.svg"),
        ),
        (
            "tile",
            include_bytes!("../../../tests/render/pages/img/tile.svg"),
        ),
        (
            "hostile",
            include_bytes!("../../../tests/render/pages/img/hostile.svg"),
        ),
    ] {
        hostile_battery(name, data, &as_decoded);
    }
}

#[test]
fn random_bytes_behind_svg_prefixes_never_panic() {
    random_bytes_battery(
        b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>",
        7,
        &as_decoded,
    );
    random_bytes_battery(b"<svg width='8' height='8'><path d='", 11, &as_decoded);
    random_bytes_battery(b"<svg width='8' height='8'><rect style='", 13, &as_decoded);
    random_bytes_battery(b"<svg width='8' height='8'><g transform='", 17, &as_decoded);
    random_bytes_battery(b"<svg width='8' height='8'><style>", 19, &as_decoded);
}

#[test]
fn mutated_attribute_values_never_panic() {
    // Splice nasty tokens into every attribute value of a rich document.
    let src = include_str!("../../../tests/render/pages/img/paths.svg");
    let nasty = [
        "",
        "-1",
        "1e999",
        "nan",
        "0",
        "#",
        "url(#",
        "1,2,3",
        "M",
        "a 1 1 0 2 2 1 1",
        "999999999999999999999999",
    ];
    let limits = small_limits();
    let mut count = 0;
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"'
            && let Some(end) = src[i + 1..].find('"')
        {
            for n in nasty {
                let mut s = String::new();
                s.push_str(&src[..=i]);
                s.push_str(n);
                s.push_str(&src[i + 1 + end..]);
                let r = as_decoded(s.as_bytes(), &limits);
                check_result(&r, &limits);
                count += 1;
            }
            i += end + 1;
        }
        i += 1;
    }
    assert!(count > 200, "{count}");
}

// -- used-size rendering (ADR 051) ------------------------------

#[test]
fn ratio_only_means_viewbox_without_absolute_size() {
    let ro = |attrs: &str| {
        Document::parse(format!("<svg {NS} {attrs}/>").as_bytes())
            .unwrap()
            .is_ratio_only()
    };
    assert!(ro("viewBox='0 0 24 24'"));
    assert!(ro("width='100%' viewBox='0 0 24 24'"));
    assert!(!ro("width='24' viewBox='0 0 24 24'"));
    assert!(!ro("height='24' viewBox='0 0 24 24'"));
    assert!(!ro("width='24' height='24'"));
    assert!(!ro(""));
}

#[test]
fn rendering_larger_is_sharp_and_reruns_preserve_aspect_ratio() {
    let doc = Document::parse(
        format!(
            "<svg {NS} width='10' height='10' viewBox='0 0 10 10'><rect width='5' height='10'/></svg>"
        )
        .as_bytes(),
    )
    .unwrap();
    // 4x: the rect's edge is exactly at x = 20, with no blur.
    let big = doc
        .render(40, 40, [0, 0, 0, 255], &Limits::DEFAULT)
        .unwrap();
    assert_eq!(px(&big, 19, 20), [0, 0, 0, 255]);
    assert_eq!(px(&big, 20, 20)[3], 0);
    // A 40x20 box: meet, centred, so the rect covers x 10..20 only.
    let wide = doc
        .render(40, 20, [0, 0, 0, 255], &Limits::DEFAULT)
        .unwrap();
    assert_eq!(px(&wide, 9, 10)[3], 0);
    assert_eq!(px(&wide, 10, 10)[3], 255);
    assert_eq!(px(&wide, 19, 10)[3], 255);
    assert_eq!(px(&wide, 20, 10)[3], 0);
}

// -- words --------------------------------------------------------------------

/// Letters that are squares of half an em, and a space that is as wide.
struct Squares;

impl Letters for Squares {
    fn write(&self, words: &str, how: &Lettering, spacing: i64) -> Option<Written> {
        let half = 1 << 15;
        let mut out = Written::default();
        for c in words.chars() {
            let (a, b) = (out.advance, out.advance + half);
            if c != ' ' && how.family.as_ref() != "none" {
                let corners = [Step::Line(b, 0), Step::Line(b, -half), Step::Line(a, -half)];
                out.steps.push(Step::Move(a, 0));
                out.steps.extend(corners);
                out.steps.push(Step::Close);
            }
            out.advance = b + spacing;
        }
        Some(out)
    }
}

/// Which pixels of the row have ink: `#` for black, `r` for red.
fn row(svg: &str, y: u32) -> String {
    let svg = format!("<svg {NS} width='40' height='20' font-size='4'>{svg}</svg>");
    let doc = Document::parse(svg.as_bytes()).unwrap();
    let img = doc
        .render_written(40, 20, [0, 0, 0, 255], &Limits::DEFAULT, Some(&Squares))
        .unwrap();
    let ink = (0..40).map(|x| match px(&img, x, y) {
        [_, _, _, 0] => '.',
        [255, 0, 0, _] => 'r',
        _ => '#',
    });
    ink.collect::<String>().trim_end_matches('.').to_owned()
}

#[test]
fn words_stand_where_they_are_put() {
    for (svg, y, want) in [
        ("<text x='2' y='10'>ab c</text>", 9, "..####..##"),
        ("<text x='2' y='10'>ab c</text>", 10, ""),
        ("<text x='2' y='10'>ab c</text>", 7, ""),
        // Spaces at the ends and more than one are none.
        ("<text y='10'>\n  a \n b  </text>", 9, "##..##"),
        (
            "<text y='10' xml:space='preserve'> a  b</text>",
            9,
            "..##....##",
        ),
        // The end and the middle, of all that has no place of its own.
        (
            "<text x='20' y='10' text-anchor='end'>ab</text>",
            9,
            "................####",
        ),
        (
            "<text x='20' y='10' text-anchor='middle'>a<tspan fill='red'>b</tspan></text>",
            9,
            "..................##rr",
        ),
        (
            "<text x='0 10 14' y='10'>abcd</text>",
            9,
            "##........##..####",
        ),
        (
            "<text y='10'>a<tspan dx='2'>b</tspan>c</text>",
            9,
            "##..####",
        ),
        (
            "<text y='10'>a<tspan x='8' y='16'>b</tspan></text>",
            15,
            "........##",
        ),
        ("<text y='10' letter-spacing='2'>ab</text>", 9, "##..##"),
        (
            "<text y='10'><tspan font-size='2em'>a</tspan>b</text>",
            7,
            "####",
        ),
        (
            "<text y='10' style='font: bold 8px/2 x'>a</text>",
            7,
            "####",
        ),
        // Half an x below, for the middle.
        ("<text y='8' dominant-baseline='hanging'>a</text>", 10, "##"),
        (
            "<text y='10'>a<tspan display='none'>b</tspan>c</text>",
            9,
            "####",
        ),
        ("<text y='10' visibility='hidden'>a</text>", 9, ""),
        ("<text y='10' font-family='none'>a</text>", 9, ""),
        ("<text y='10' font-size='0'>a</text>", 9, ""),
        (
            "<defs><text id='t' y='10'>a</text></defs><use href='#t' x='4'/>",
            9,
            "....##",
        ),
        (
            "<text y='10'>a<title>b</title><tspan>c<a>d</a></tspan></text>",
            9,
            "######",
        ),
    ] {
        assert_eq!(row(svg, y), want, "{svg}");
    }
    // Without letters there are no words, and nothing else is missing.
    let svg = format!("<svg {NS} width='4' height='4'><text y='4'>a</text></svg>");
    assert!(render(&svg).rgba.iter().all(|b| *b == 0));
}

#[test]
fn a_line_is_under_the_shape_or_as_wide_at_every_size() {
    let around = "<rect x='4' y='4' width='8' height='8' fill='red' stroke='black' \
                  stroke-width='4' PAINT/>";
    assert_eq!(row(&around.replace("PAINT", ""), 8), "..####rrrr####");
    let under = around.replace("PAINT", "paint-order='stroke'");
    assert_eq!(row(&under, 8), "..##rrrrrrrr##");
    let line = "<g transform='scale(4)'><path d='M0 0V5' stroke='black' stroke-width='4' W/></g>";
    assert_eq!(row(&line.replace('W', ""), 8), "########");
    let same = line.replace('W', "vector-effect='non-scaling-stroke'");
    assert_eq!(row(&same, 8), "##");
}

#[test]
fn a_book_in_a_picture_is_not_drawn_to_its_end() {
    let many = "ab ".repeat(200_000);
    let mut all = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>");
    all.push_str(&format!("<text y='5'>{many}</text></svg>"));
    let doc = Document::parse(all.as_bytes()).unwrap();
    let limits = Limits::DEFAULT;
    let img = doc.render_written(9, 9, [0, 0, 0, 255], &limits, Some(&Squares));
    assert!(img.is_ok_and(|i| px(&i, 0, 4)[3] == 255));
}

#[test]
fn a_mask_lets_through_what_is_light_in_it() {
    let img = render(
        "<svg width='12' height='4'>\
         <mask id='m' maskUnits='userSpaceOnUse' x='0' y='0' width='10' height='4'>\
         <rect width='4' height='4' fill='#fff'/><rect x='4' width='4' height='4' fill='#f00'/>\
         <rect x='8' width='4' height='4' fill='#fff'/></mask>\
         <g mask='url(#m)'><rect width='12' height='4' fill='#00f'/></g></svg>",
    );
    assert_eq!(px(&img, 1, 1), [0, 0, 255, 255]);
    let [_, _, _, red] = px(&img, 5, 1);
    assert!((52..56).contains(&red), "{red}");
    assert_eq!(px(&img, 9, 1)[3], 255);
    assert_eq!(px(&img, 11, 1)[3], 0, "past what it is for");

    // By how much is there, and in parts of the box around what it is on.
    let img = render(
        "<svg width='8' height='4'>\
         <mask id='m' maskContentUnits='objectBoundingBox' style='mask-type:alpha'>\
         <rect width='.5' height='1' fill='#000'/></mask>\
         <g mask='url(#m)'><rect x='2' width='4' height='4' fill='#00f'/></g>\
         <mask id='self'><rect width='8' height='4' mask='url(#self)' fill='#fff'/></mask>\
         <rect y='3' width='1' height='1' mask='url(#self)'/></svg>",
    );
    assert_eq!(px(&img, 3, 1), [0, 0, 255, 255]);
    assert_eq!(px(&img, 4, 1)[3], 0);
    // One that names nothing is none.
    let img = render("<svg width='1' height='1'><rect width='1' height='1' mask='url(#x)'/></svg>");
    assert_eq!(px(&img, 0, 0)[3], 255);
}

#[test]
fn a_clip_may_use_what_is_elsewhere_and_be_cut_itself() {
    let img = render(
        "<svg width='10' height='4'><defs><rect id='a' width='6' height='4'/></defs>\
         <clipPath id='half'><rect x='2' width='8' height='4'/></clipPath>\
         <clipPath id='b' clip-path='url(#half)'><use href='#a'/></clipPath>\
         <g clip-path='url(#b)'><rect width='10' height='4' fill='#0f0'/></g></svg>",
    );
    let seen = |x| px(&img, x, 1)[3];
    assert_eq!([0, 2, 5, 6].map(seen), [0, 255, 255, 0]);
    let img = render(
        "<svg width='10' height='4'>\
         <clipPath id='b' clipPathUnits='objectBoundingBox'><rect width='.5' height='1'/></clipPath>\
         <rect x='2' width='8' height='4' clip-path='url(#b)'/></svg>",
    );
    let seen = |x| px(&img, x, 1)[3];
    assert_eq!([1, 2, 5, 6].map(seen), [0, 255, 255, 0]);
}

/// Two pixels, red and blue.
const DOTS: &str = "data:image/bmp;base64,Qk0+AAAAAAAAADYAAAAoAAAAAgAAAAEAAAABABgAAAAAAAgAAAAAAAAAAAAAAAAAAAAAAAAAAAD//wAAAAA=";

#[test]
fn a_pattern_goes_on_and_a_picture_does_not() {
    let img = render(
        "<svg width='12' height='4'>\
         <pattern id='a' width='4' height='4' patternUnits='userSpaceOnUse'>\
         <rect width='2' height='4' fill='red'/></pattern>\
         <pattern id='b' href='#a' x='1'/>\
         <rect width='8' height='4' fill='url(#a)'/>\
         <rect x='8' width='4' height='4' fill='url(#b) lime'/></svg>",
    );
    let seen: Vec<u8> = (0..12).map(|x| px(&img, x, 2)[3]).collect();
    assert_eq!(seen, [255, 255, 0, 0, 255, 255, 0, 0, 0, 255, 255, 0]);

    // The way that drawing programs put a photo into a shape.
    let shown = render(&format!(
        "<svg width='8' height='4' xmlns:xlink='http://www.w3.org/1999/xlink'>\
         <rect width='8' height='4' fill='url(#p)'/><defs>\
         <pattern id='p' patternContentUnits='objectBoundingBox' width='1' height='1'>\
         <use xlink:href='#i' transform='scale(.5 1)'/></pattern>\
         <image id='i' width='2' height='1' xlink:href='{DOTS}'/></defs></svg>"
    ));
    assert_eq!(px(&shown, 0, 1), [255, 0, 0, 255]);
    assert_eq!(px(&shown, 7, 1), [0, 0, 255, 255]);

    let img = render(&format!(
        "<svg width='8' height='4'><image x='1' width='4' height='4' href='{DOTS}'/>\
         <image x='6' width='2' height='4' preserveAspectRatio='none' href='{DOTS}'/>\
         <image width='8' height='4' href='https://a.example/a.png'/></svg>"
    ));
    assert_eq!(px(&img, 2, 0)[3], 0, "it keeps its shape");
    assert_eq!(px(&img, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&img, 4, 2), [0, 0, 255, 255]);
    assert_eq!(px(&img, 5, 2)[3], 0);
    assert_eq!(
        (px(&img, 6, 0), px(&img, 7, 3)),
        ([255, 0, 0, 255], [0, 0, 255, 255])
    );
}

#[test]
fn a_radial_gradient_may_begin_off_its_middle() {
    let img = render(
        "<svg width='21' height='21'><radialGradient id='g' fx='.25'>\
         <stop stop-color='#fff'/><stop offset='1'/></radialGradient>\
         <circle cx='10.5' cy='10.5' r='10.5' fill='url(#g)'/></svg>",
    );
    let light = |x| px(&img, x, 10)[0];
    assert!(light(5) > 240, "{}", light(5));
    assert!(light(10) < 200 && light(1) < 90 && light(19) < 25);
    assert!(light(1) < light(3) && light(15) < light(10));
}

#[test]
fn a_document_that_draws_everything_many_times_over_is_not_drawn() {
    let many = "<rect width='9' height='9' fill='url(#a)' mask='url(#m)'/>".repeat(3000);
    let nested = format!(
        "<svg width='2000' height='1000'>\
         <pattern id='a' width='1' height='1'><rect width='2000' height='900' fill='url(#b)'/></pattern>\
         <pattern id='b' width='1' height='1'><rect width='2000' height='900' fill='url(#a)'/></pattern>\
         <mask id='m'><rect width='2000' height='1000' fill='#fff'/></mask>{many}</svg>"
    );
    let r = svg_decode(nested.as_bytes(), &Limits::DEFAULT);
    assert!(matches!(r, Err(DecodeError::LimitExceeded(_))), "{r:?}");
}

#[test]
fn a_line_has_an_arrow_at_its_end() {
    let of = |marker: &str, line: &str| {
        let arrow = "<path fill='red' d='M0 0L4 2L0 4z'/>";
        format!(
            "<g fill='none'><marker id='a' markerWidth='4' markerHeight='4' {marker}>\
             {arrow}</marker></g><g stroke='black' stroke-width='2'>{line}</g>"
        )
    };
    let user = "markerUnits='userSpaceOnUse' refY='2' orient='auto'";
    let end = "<path d='M0 8H10' marker-end='url(#a)'/>";
    assert_eq!(row(&of(user, end), 8), "##########rrrr");
    // As wide as the line, if nobody says otherwise.
    assert_eq!(row(&of("refY='2'", end), 9), "..........rrrrrr");
    // The point that is at the end, and the size of what is in it.
    let to = "markerUnits='userSpaceOnUse' viewBox='0 0 4 4' refX='4' refY='2'";
    assert_eq!(row(&of(to, end), 8), "######rr##");
    // Turned round at the start.
    let both = "<line x1='6' y1='8' x2='10' y2='8' marker-start='url(#a)' \
                marker-end='url(#a)'/>";
    let back = user.replace("auto", "auto-start-reverse");
    assert_eq!(row(&of(&back, both), 8), "..rrrr####rrrr");
    // At each corner between, and nowhere else.
    let mid = "<polyline fill='none' points='0,8 4,8 10,8' style='marker-mid:url(#a)'/>";
    assert_eq!(row(&of(user, mid), 8), "####rr####");
    // One that is not there, one that shows itself, and a shape that has no corners.
    let other = "<path d='M0 8H10' marker-end='url(#b)'/>";
    assert_eq!(row(&of(user, other), 8), "##########");
    let itself = "<marker id='b'><path d='M0 0H1' marker-end='url(#b)'/></marker>";
    let itself = format!("{itself}{other}");
    assert_eq!(row(&of(user, &itself), 8).get(..10), Some("##########"));
    let around = "<rect width='4' height='4' marker-end='url(#a)' stroke='none'/>";
    assert_eq!(row(&of(user, around), 5), "");
}

#[test]
fn a_rule_says_where_a_shape_is_and_how_it_is_moved() {
    let all = [
        // Rules go before attributes.
        (
            "<rect style='x:2px;width:6px;height:50%' x='9'/>",
            "..######",
        ),
        ("<circle style='r:3px;cx:10%;cy:5px' r='9'/>", ".######"),
        (
            "<path style='d: path(\"M3 0h4v20h-4\")' d='M0 0h1'/>",
            "...####",
        ),
        // Parts of a move are of the picture, and around its corner.
        (
            "<rect width='4' height='4' style='transform:translate(10%, 25%)'/>",
            "....####",
        ),
        (
            "<rect width='4' height='4' style='transform:translate3d(100%,0,0);\
             transform-box:fill-box' y='4'/>",
            "....####",
        ),
        (
            "<rect x='2' width='8' height='20' style='transform:scale(.5);\
             transform-box:fill-box;transform-origin:right center'/>",
            "......####",
        ),
        (
            "<rect x='4' width='2' height='8' style='transform:rotate(-.25turn);\
             transform-origin:4px 5px'/>",
            "",
        ),
        (
            "<rect x='4' y='2' width='2' height='6' style='transform:rotate(90deg);\
             transform-origin:4px 5px'/>",
            ".######",
        ),
        // An attribute counts where no rule says how, around the corner that one says.
        (
            "<rect width='4' height='9' transform='translate(9)' style='transform:scale(2)'/>",
            "########",
        ),
        (
            "<rect width='4' height='9' transform='translate(9)' style='transform:none'/>",
            ".........####",
        ),
        (
            "<rect width='4' height='9' transform='scale(2)' style='transform-origin:2px 0'/>",
            "######",
        ),
        // What isn't understood changes nothing.
        (
            "<rect width='4' height='9' style='transform:fly(3px);x:auto;d:none' x='1'/>",
            ".####",
        ),
    ];
    for (svg, want) in all {
        assert_eq!(row(svg, 5), want, "{svg}");
    }
}

#[test]
fn a_filter_changes_what_is_drawn() {
    let draw = |defs: &str, on: &str| {
        render(&format!(
            "<svg {NS} width='40' height='40' color-interpolation-filters='sRGB'>\
             <filter id='f' {defs}</filter>{on}</svg>"
        ))
    };
    let square = "<rect x='10' y='10' width='10' height='10' fill='#f00' filter='url(#f)'/>";
    let all = "x='-100%' y='-100%' width='300%' height='300%'>";
    // What an editor writes for a shadow: it is under the shape and not in it.
    let img = draw(
        &format!(
            "{all}<feFlood flood-opacity='0' result='B'/>\
             <feColorMatrix in='SourceAlpha' values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 127 0' \
             result='hard'/><feOffset dx='8'/><feComposite in2='hard' operator='out'/>\
             <feColorMatrix values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 .5 0'/>\
             <feBlend in2='B' result='s'/><feBlend in='SourceGraphic' in2='s'/>"
        ),
        square,
    );
    assert_eq!(px(&img, 15, 15), [255, 0, 0, 255]);
    assert_eq!(px(&img, 24, 15), [0, 0, 255, 128]);
    assert_eq!(px(&img, 15, 24), [0; 4]);
    // The region cuts off what is outside of it, and one that is no size shows nothing.
    let img = draw(
        "x='0' y='0' width='1' height='1'><feOffset dx='4'/>",
        square,
    );
    assert_eq!(
        (
            px(&img, 13, 15)[3],
            px(&img, 19, 15)[3],
            px(&img, 22, 15)[3]
        ),
        (0, 255, 0)
    );
    let img = draw("width='0'><feOffset/>", square);
    assert_eq!(px(&img, 15, 15), [0; 4]);
    // Blurred it is as much as it was, over more room.
    let img = draw(&format!("{all}<feGaussianBlur stdDeviation='2'/>"), square);
    let edge = px(&img, 10, 15)[3];
    assert!(
        (90..166).contains(&edge) && px(&img, 7, 15)[3] > 0,
        "{edge}"
    );
    // A step that isn't known here takes the whole filter away, and so does no filter.
    for none in [
        "><feOffset dx='30'/><feDiffuseLighting/>",
        "><feOffset dx='30'/><feImage href='a.png'/>",
    ] {
        assert_eq!(px(&draw(none, square), 15, 15), [255, 0, 0, 255], "{none}");
    }
    let lost = square.replace("#f)", "#g)");
    assert_eq!(
        px(&draw("><feOffset dx='30'/>", &lost), 15, 15),
        [255, 0, 0, 255]
    );
    // Two colours are mixed as light is, unless it is said that they aren't.
    let half = "><feFlood flood-color='red' result='r'/><feFlood flood-color='lime'/>\
                <feComposite operator='arithmetic' k2='.5' k3='.5' in2='r'/>";
    let gives = |space: &str| {
        let f = format!("color-interpolation-filters='{space}'{half}");
        px(&draw(&f, square), 15, 15)
    };
    assert_eq!(gives("sRGB"), [128, 128, 0, 255]);
    assert_eq!(gives("linearRGB"), [188, 188, 0, 255]);
    // Functions do as those of a page do.
    for (how, want) in [
        ("invert(1)", [0, 255, 255, 255]),
        ("opacity(50%)", [255, 0, 0, 128]),
        ("grayscale()", [54, 54, 54, 255]),
        ("brightness(.5)", [128, 0, 0, 255]),
        ("invert(1) invert(1)", [255, 0, 0, 255]),
        ("fly(1)", [255, 0, 0, 255]),
    ] {
        let on = square.replace("url(#f)", how);
        assert_eq!(px(&draw(">", &on), 15, 15), want, "{how}");
    }
    let on = square.replace("url(#f)", "drop-shadow(0 12px 0 lime)");
    assert_eq!(px(&draw(">", &on), 15, 25), [0, 255, 0, 255]);
    // A filter without steps shows nothing.
    assert_eq!(px(&draw(">", square), 15, 15), [0; 4]);
}

/// A picture in another, a symbol and a marker are cut off at their edges.
#[test]
fn what_reaches_out_of_a_box_is_cut_off() {
    let big = "<rect x='-50' y='-50' width='200' height='200' fill='#f00'/>";
    let seen = |inside: &str| {
        let i = render(&format!(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' \
             width='40' height='40'>{inside}</svg>"
        ));
        let red = |p: &&[u8]| p[3] == 255 && p[0] == 255;
        let (mut n, mut first) = (0, None);
        for (at, _) in i.rgba.chunks(4).enumerate().filter(|(_, p)| red(p)) {
            n += 1;
            first = first.or(Some((at % 40, at / 40)));
        }
        (n, first.unwrap_or_default())
    };
    let at = "x='10' y='5' width='20' height='10'";
    assert_eq!(seen(&format!("<svg {at}>{big}</svg>")), (200, (10, 5)));
    assert_eq!(
        seen(&format!("<svg {at} overflow='visible'>{big}</svg>")).0,
        1600
    );
    let open = "style='overflow: visible'";
    assert_eq!(seen(&format!("<svg {at} {open}>{big}</svg>")).0, 1600);
    // One in the other, and what comes after is not cut.
    let two = format!("<svg {at}><svg x='15' width='20' height='4'>{big}</svg></svg>");
    assert_eq!(seen(&two), (20, (25, 5)));
    let after = format!("<svg {at}/><rect width='40' height='1' fill='#f00'/>");
    assert_eq!(seen(&after).0, 40);
    let of = |more: &str| {
        format!("<symbol id='a' viewBox='0 0 4 4' {more}>{big}</symbol><use xlink:href='#a' {at}/>")
    };
    assert_eq!(seen(&of("")), (200, (10, 5)));
    assert_eq!(seen(&of("overflow='visible'")).0, 1600);
    let line = "<path d='M20 20h1' stroke-width='2' stroke='none' marker-start='url(#m)'/>";
    let marker = format!("<marker id='m' markerWidth='3' markerHeight='3'>{big}</marker>{line}");
    assert_eq!(seen(&marker), (36, (20, 20)));
    // A tile begins again with a box of its own.
    let tile = format!(
        "<pattern id='p' width='8' height='8' patternUnits='userSpaceOnUse'>\
         <rect width='8' height='8' fill='#f00'/></pattern>\
         <svg {at}><rect width='99' height='99' fill='url(#p)'/></svg>"
    );
    assert_eq!(seen(&tile), (200, (10, 5)));
}
