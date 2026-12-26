//! HTML presentational hints, as CSS declaration text.
//!
//! HTML Standard section 15.3.8 ("Tables") maps the table elements to CSS and the
//! legacy attributes (`border`, `cellspacing`, `cellpadding`, `width`, `align`,
//! `valign`, `bgcolor`, ...) to declarations at the **presentational hint**
//! cascade level: above the user-agent sheet, below every author rule. This module
//! produces the declaration text; `data.rs` parses it once per element, with the
//! `style` attribute parser, when the style table is built, and `element.rs` hands
//! the parsed block to stylo.
//!
//! The element's `display` is in here too. It is the user-agent default for the
//! table elements, and putting it at this level (rather than in a stylesheet each
//! embedder would have to carry) means every embedder gets tables without
//! copying a table of rules around; an author's `display` still wins.

use px_dom::{Arena, NodeId};

/// The legacy-colour parse that matters in practice: `#rgb`, `#rrggbb`, a bare hex
/// string, or a named colour passed through.
fn legacy_color(value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    let bare = v.strip_prefix('#').unwrap_or(v);
    if matches!(bare.len(), 3 | 6) && bare.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{bare}"));
    }
    if v.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Some(v.to_owned());
    }
    None
}

/// An address as a string of a stylesheet, or none where there is no address.
fn quoted(value: &str) -> Option<String> {
    let mut out = String::from("\"");
    for c in value.trim().chars().filter(|c| !c.is_control()) {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    (out.len() > 2).then_some(out)
}

/// HTML's "rules for parsing a dimension value", reduced to what pages write: a
/// non-negative integer (pixels) or an integer followed by `%`.
fn dimension(value: &str) -> Option<String> {
    let (number, percent) = quantity(value)?;
    let unit = if percent { "%" } else { "px" };
    Some(format!("{number}{unit}"))
}

/// The number at the beginning of a dimension, and whether a `%` comes after it.
fn quantity(value: &str) -> Option<(&str, bool)> {
    let v = value.trim();
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let whole = digits(v);
    if whole == 0 {
        return None;
    }
    let rest = v.get(whole..)?;
    let part = rest.strip_prefix('.').map_or(0, digits);
    let end = if part > 0 { whole + 1 + part } else { whole };
    let after = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    Some((v.get(..end)?, after.starts_with('%')))
}

/// HTML's "rules for parsing non-negative integers", pixels.
fn non_negative(value: &str) -> Option<u32> {
    let v = value.trim();
    let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok().map(|n| n.min(100_000))
}

fn attr<'a>(arena: &'a Arena, id: NodeId, name: &str) -> Option<&'a str> {
    arena
        .get(id)?
        .attrs()?
        .iter()
        .find(|a| a.name.ns == html5ever::ns!() && &*a.name.local == name)
        .map(|a| &*a.value)
}

/// The nearest `table` ancestor of a cell, looking through at most a row and a
/// row group (and anything else in between, a few levels at most).
fn table_ancestor(arena: &Arena, id: NodeId) -> Option<NodeId> {
    let mut cur = arena.get(id)?.parent();
    for _ in 0..4 {
        let n = cur?;
        let node = arena.get(n)?;
        if node
            .element_name()
            .is_some_and(|q| q.ns == html5ever::ns!(html) && &*q.local == "table")
        {
            return Some(n);
        }
        cur = node.parent();
    }
    None
}

/// HTML's "rules for parsing a list of dimensions", as the tracks of a grid. What is not all
/// taken by them is shared out as the standard says ("the frameset layout").
fn tracks(value: &str) -> String {
    /// More than that many are not somebody's page.
    const MOST: usize = 100;
    let list = value.trim().trim_end_matches(',');
    let sizes: Vec<(f64, char)> = list
        .split(',')
        .take(MOST)
        .map(|one| {
            let one = one.trim();
            let kind = one.chars().rev().find(|c| matches!(c, '%' | '*'));
            let number = quantity(one).and_then(|(n, _)| n.parse().ok());
            match kind {
                Some('*') => (number.unwrap_or(1.0), '*'),
                Some(_) => (number.unwrap_or(0.0), '%'),
                None => (number.unwrap_or(if one.is_empty() { 1.0 } else { 0.0 }), {
                    if one.is_empty() { '*' } else { 'p' }
                }),
            }
        })
        .collect();
    let has = |kind: char| sizes.iter().any(|(n, k)| *k == kind && *n > 0.0);
    let (shares, parts) = (has('*'), has('%'));
    let one = |(n, kind): &(f64, char)| match kind {
        'p' if shares || parts => format!("{n}px"),
        '%' if shares => format!("{n}%"),
        _ => format!("minmax(0,{n}fr)"),
    };
    sizes.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// Whether there is something between the frames of a `frameset`: not when it, one that it is in
/// or one of its frames says so.
fn has_edges(arena: &Arena, id: NodeId) -> bool {
    let none = |n: NodeId| {
        let is = |name: &str| {
            attr(arena, n, name).is_some_and(|v| matches!(v.trim(), "0" | "no" | "NO" | "No"))
        };
        is("frameborder") || is("border") || is("framespacing")
    };
    let is_set = |n: &NodeId| arena.get(*n).is_some_and(|n| n.is_html("frameset"));
    let up = |n: &NodeId| arena.get(*n).and_then(px_dom::Node::parent);
    let mut around = std::iter::successors(Some(id), up)
        .take_while(is_set)
        .take(16);
    let inside = arena.children(id).unwrap_or_default();
    !around.any(none) && !inside.into_iter().any(none)
}

fn align_keyword(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" => Some("left"),
        "right" => Some("right"),
        "center" | "middle" => Some("center"),
        "justify" => Some("justify"),
        _ => None,
    }
}

/// The same on a part of a table, where it places the blocks in a cell too.
fn align_blocks(value: &str) -> Option<&'static str> {
    Some(match align_keyword(value)? {
        "left" => "-webkit-left",
        "right" => "-webkit-right",
        "center" => "-webkit-center",
        other => other,
    })
}

fn valign_keyword(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" => Some("top"),
        "middle" => Some("middle"),
        "bottom" => Some("bottom"),
        "baseline" => Some("baseline"),
        _ => None,
    }
}

/// How many `ul`, `ol` and `menu` elements enclose `id`.
fn list_depth(arena: &Arena, id: NodeId) -> usize {
    let mut depth = 0;
    let mut cur = arena.get(id).and_then(px_dom::Node::parent);
    while let Some(n) = cur {
        let Some(node) = arena.get(n) else { break };
        if node.element_name().is_some_and(|q| {
            q.ns == html5ever::ns!(html) && matches!(&*q.local, "ul" | "ol" | "menu")
        }) {
            depth += 1;
        }
        cur = node.parent();
    }
    depth
}

/// HTML's `type` attribute on a list or list item, as a `list-style-type`.
fn list_type(local: &str, value: &str) -> Option<&'static str> {
    let numbered = match value {
        "1" => Some("decimal"),
        "a" => Some("lower-alpha"),
        "A" => Some("upper-alpha"),
        "i" => Some("lower-roman"),
        "I" => Some("upper-roman"),
        _ => None,
    };
    let bullet = match value.to_ascii_lowercase().as_str() {
        "disc" => Some("disc"),
        "circle" => Some("circle"),
        "square" => Some("square"),
        _ => None,
    };
    match local {
        "ol" => numbered,
        "ul" | "menu" => bullet,
        _ => numbered.or(bullet),
    }
}

/// What closes all that a value leaves open: its end does (css-syntax-3, section 5.4.8), and
/// not what is written after it here. `None` for one that would close something around it, or
/// that hides what comes next.
fn left_open(value: &str) -> Option<String> {
    let mut open = Vec::new();
    let mut quote = None;
    let mut all = value.chars();
    while let Some(c) = all.next() {
        match c {
            '\\' => {
                all.next()?;
            }
            _ if quote == Some(c) => quote = None,
            '\n' if quote.is_some() => return None,
            _ if quote.is_some() => {}
            '"' | '\'' => quote = Some(c),
            '(' => open.push(')'),
            '[' => open.push(']'),
            ')' | ']' if open.pop() != Some(c) => return None,
            _ => {}
        }
    }
    (!value.contains("/*")).then(|| quote.into_iter().chain(open.into_iter().rev()).collect())
}

/// SVG 2, "presentation attributes": a number is a length in pixels.
fn svg_css_for(arena: &Arena, id: NodeId) -> Option<String> {
    let mut css = String::new();
    let node = arena.get(id)?;
    let is_svg = node.element_name().is_some_and(|n| &*n.local == "svg");
    let attrs = node.attrs()?.iter();
    for a in attrs.filter(|a| a.name.ns == html5ever::ns!()) {
        let name = &*a.name.local;
        let value = a.value.trim();
        // One value, and nothing after it that would be another declaration.
        let one = !value.is_empty() && !value.contains([';', '{', '}', '!']);
        let known = matches!(name, "width" | "height") && is_svg
            || name == "display"
            || name == "pointer-events"
            || crate::svg_style::HINTS.contains(&name);
        if !one || !known {
            continue;
        }
        if name == "filter"
            && let Some(named) = crate::lacking::named_filter(value)
        {
            css.push_str(&named);
            css.push(';');
            continue;
        }
        let digits = value.strip_prefix('-').unwrap_or(value);
        let number = digits.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        let lengths = [
            "stroke-width",
            "stroke-dashoffset",
            "width",
            "height",
            "font-size",
            "letter-spacing",
        ];
        let unit = if number && lengths.contains(&name) {
            "px"
        } else {
            ""
        };
        let Some(end) = left_open(value) else {
            continue;
        };
        if name == "transform-origin" {
            // Each of its numbers is a length.
            let all = value.split_whitespace().map(|v| {
                let number = v.parse::<f32>().is_ok_and(f32::is_finite);
                format!("{v}{}", if number { "px" } else { "" })
            });
            let all = all.collect::<Vec<_>>().join(" ");
            css.push_str(&format!("{name}:{all}{end};"));
            continue;
        }
        let name = crate::lacking::name_of(name);
        let one = format!("{name}:{value}{end}{unit};");
        if name == "pointer-events" {
            css.push_str(&crate::lacking::readable(&one));
        } else {
            css.push_str(&one);
        }
    }
    (!css.is_empty()).then_some(css)
}

/// The declarations for element `id`, or `None` when it has none.
#[must_use]
pub fn css_for(arena: &Arena, id: NodeId) -> Option<String> {
    let own = own_css_for(arena, id);
    let Some(right) = crate::reading::from_the_right(arena, id) else {
        return own;
    };
    let side = if right { "rtl" } else { "ltr" };
    Some(format!("{}direction:{side};", own.unwrap_or_default()))
}

fn own_css_for(arena: &Arena, id: NodeId) -> Option<String> {
    let node = arena.get(id)?;
    let name = node.element_name()?;
    if name.ns == html5ever::ns!(svg) {
        return svg_css_for(arena, id);
    }
    if name.ns != html5ever::ns!(html) {
        return None;
    }
    let mut css = String::new();
    let get = |n: &str| attr(arena, id, n);
    if let "body" | "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" = &*name.local {
        if let Some(c) = get("bgcolor").and_then(legacy_color) {
            css.push_str(&format!("background-color:{c};"));
        }
        if let Some(u) = get("background").and_then(quoted) {
            css.push_str(&format!("background-image:url({u});"));
        }
    }
    match &*name.local {
        "table" => {
            css.push_str(
                "display:table;box-sizing:border-box;border-spacing:2px;text-indent:0;\
                 border-color:gray;",
            );
            if let Some(n) = get("border").and_then(non_negative) {
                // `border` with a value maps to border-width and, for a non-zero
                // width, the outset style (HTML section 15.3.8).
                css.push_str(&format!("border-width:{n}px;"));
                if n > 0 {
                    css.push_str("border-style:outset;");
                }
            } else if get("border").is_some() {
                css.push_str("border-width:1px;border-style:outset;");
            }
            if let Some(n) = get("cellspacing").and_then(non_negative) {
                css.push_str(&format!("border-spacing:{n}px;"));
            }
            if let Some(d) = get("width").and_then(dimension) {
                css.push_str(&format!("width:{d};"));
            }
            if let Some(d) = get("height").and_then(dimension) {
                css.push_str(&format!("height:{d};"));
            }
            if let Some(c) = get("bordercolor").and_then(legacy_color) {
                css.push_str(&format!("border-color:{c};"));
            }
            match get("align")
                .map(|a| a.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("left") => css.push_str("float:left;"),
                Some("right") => css.push_str("float:right;"),
                Some("center" | "middle") => css.push_str("margin-left:auto;margin-right:auto;"),
                _ => {}
            }
        }
        "caption" => {
            css.push_str("display:table-caption;text-align:center;");
            if let Some(a) = get("align").and_then(align_keyword) {
                css.push_str(&format!("text-align:{a};"));
            }
        }
        "colgroup" | "col" => {
            css.push_str(if &*name.local == "col" {
                "display:table-column;"
            } else {
                "display:table-column-group;"
            });
            if let Some(d) = get("width").and_then(dimension) {
                css.push_str(&format!("width:{d};"));
            }
        }
        "thead" | "tbody" | "tfoot" => {
            css.push_str(match &*name.local {
                "thead" => "display:table-header-group;",
                "tfoot" => "display:table-footer-group;",
                _ => "display:table-row-group;",
            });
            css.push_str("vertical-align:middle;");
            if let Some(a) = get("align").and_then(align_blocks) {
                css.push_str(&format!("text-align:{a};"));
            }
            if let Some(v) = get("valign").and_then(valign_keyword) {
                css.push_str(&format!("vertical-align:{v};"));
            }
        }
        "tr" => {
            css.push_str("display:table-row;vertical-align:inherit;");
            if let Some(a) = get("align").and_then(align_blocks) {
                css.push_str(&format!("text-align:{a};"));
            }
            if let Some(v) = get("valign").and_then(valign_keyword) {
                css.push_str(&format!("vertical-align:{v};"));
            }
            if let Some(d) = get("height").and_then(dimension) {
                css.push_str(&format!("height:{d};"));
            }
        }
        "td" | "th" => {
            css.push_str("display:table-cell;vertical-align:inherit;");
            if &*name.local == "th" {
                css.push_str("font-weight:bold;");
            }
            let table = table_ancestor(arena, id);
            let mut padding = "1px".to_owned();
            if let Some(t) = table {
                if let Some(d) = attr(arena, t, "cellpadding").and_then(dimension) {
                    padding = d;
                }
                let bordered = attr(arena, t, "border")
                    .map(|b| non_negative(b).is_none_or(|n| n > 0))
                    .unwrap_or(false);
                if bordered {
                    css.push_str("border-width:1px;border-style:inset;border-color:gray;");
                }
            }
            css.push_str(&format!("padding:{padding};"));
            if let Some(d) = get("width").and_then(dimension) {
                css.push_str(&format!("width:{d};"));
            }
            if let Some(d) = get("height").and_then(dimension) {
                css.push_str(&format!("height:{d};"));
            }
            if let Some(a) = get("align").and_then(align_blocks) {
                css.push_str(&format!("text-align:{a};"));
            }
            if let Some(v) = get("valign").and_then(valign_keyword) {
                css.push_str(&format!("vertical-align:{v};"));
            }
            if get("nowrap").is_some() {
                css.push_str("white-space:nowrap;");
            }
        }
        // HTML section 15.6 ("Frames and framesets"), as a grid.
        "frameset" => {
            css.push_str("display:grid;");
            for name in ["rows", "columns"] {
                let given = get(if name == "rows" { "rows" } else { "cols" });
                let tracks = tracks(given.unwrap_or_default());
                css.push_str(&format!("grid-template-{name}:{tracks};"));
            }
            if has_edges(arena, id) {
                css.push_str("gap:4px;");
            }
        }
        // HTML section 15.4.3 ("Attributes for embedded content and images").
        "img" | "video" | "iframe" | "embed" | "object" | "canvas" | "input" => {
            let kind = &*name.local;
            if kind == "input"
                && !get("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("image"))
            {
                return None;
            }
            let both = [get("width"), get("height")];
            // The attributes of a canvas say how many pixels it has.
            if kind != "canvas" {
                for (name, value) in ["width", "height"].into_iter().zip(both) {
                    if let Some(d) = value.and_then(dimension) {
                        css.push_str(&format!("{name}:{d};"));
                    }
                }
            }
            // Its shape, until there is a picture to say it.
            if matches!(kind, "img" | "video" | "canvas" | "input")
                && let [Some((w, false)), Some((h, false))] = both.map(|v| v.and_then(quantity))
            {
                css.push_str(&format!("aspect-ratio:auto {w}/{h};"));
            }
            for (name, sides) in [
                ("hspace", ["margin-left", "margin-right"]),
                ("vspace", ["margin-top", "margin-bottom"]),
            ] {
                if let Some(d) = get(name).and_then(dimension).filter(|_| kind == "img") {
                    for side in sides {
                        css.push_str(&format!("{side}:{d};"));
                    }
                }
            }
            let border = get("border").and_then(non_negative);
            if let Some(n) = border.filter(|n| *n > 0 && kind == "img") {
                css.push_str(&format!("border:{n}px solid;"));
            }
        }
        // HTML section 15.3.6 (Lists): the default `list-style-type` of each list
        // by nesting depth, and the legacy `type` attribute. At this level so
        // every embedder gets them without carrying a rule table (as for tables);
        // an author's `list-style` still wins.
        "ol" | "ul" | "menu" | "li" => {
            let depth = list_depth(arena, id);
            let own = match &*name.local {
                "ol" => "decimal",
                "li" => "",
                _ => match depth {
                    0 => "disc",
                    1 => "circle",
                    _ => "square",
                },
            };
            let typed = get("type").and_then(|t| list_type(&name.local, t));
            let value = typed.unwrap_or(own);
            if value.is_empty() {
                return None;
            }
            css.push_str("list-style-type:");
            css.push_str(value);
            css.push(';');
        }
        // 15.3.4 (Phrasing content): what `<font>` says.
        "font" => {
            if let Some(c) = get("color").and_then(legacy_color) {
                css.push_str(&format!("color:{c};"));
            }
            if let Some(f) = get("face").and_then(font_names) {
                css.push_str(&format!("font-family:{f};"));
            }
            if let Some(s) = get("size").and_then(font_size) {
                css.push_str(&format!("font-size:{s};"));
            }
        }
        // 15.3.2 (The page).
        "body" => {
            for (name, sides) in [
                ("marginheight", ["margin-top", "margin-bottom"]),
                ("marginwidth", ["margin-left", "margin-right"]),
            ] {
                let own = get(name).or_else(|| match name {
                    "marginheight" => get("topmargin"),
                    _ => get("leftmargin"),
                });
                if let Some(n) = own.and_then(non_negative) {
                    for side in sides {
                        css.push_str(&format!("{side}:{n}px;"));
                    }
                }
            }
            if let Some(c) = get("text").and_then(legacy_color) {
                css.push_str(&format!("color:{c};"));
            }
        }
        "a" if get("href").is_some() => {
            if let Some(c) = body_of(arena).and_then(|b| attr(arena, b, "link")) {
                css.push_str(&format!("color:{};", legacy_color(c)?));
            }
        }
        // 15.3.7 (The hr element).
        "hr" => {
            match get("align")
                .map(|a| a.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("left") => css.push_str("margin-left:0;margin-right:auto;"),
                Some("right") => css.push_str("margin-left:auto;margin-right:0;"),
                Some("center") => css.push_str("margin-left:auto;margin-right:auto;"),
                _ => {}
            }
            let color = get("color").and_then(legacy_color);
            let solid = color.is_some() || get("noshade").is_some();
            if solid {
                css.push_str("border-style:solid;");
            }
            if let Some(n) = get("size").and_then(non_negative) {
                match n {
                    _ if solid => {
                        // Half of it above, half below: a line that thick.
                        css.push_str(&format!("border-width:{}px;", f64::from(n) / 2.0));
                    }
                    0 => {}
                    1 => css.push_str("border-bottom-width:0;"),
                    n => css.push_str(&format!("height:{}px;", n - 2)),
                }
            }
            if let Some(c) = color {
                css.push_str(&format!("color:{c};"));
            }
            if let Some(d) = get("width").and_then(dimension) {
                css.push_str(&format!("width:{d};"));
            }
        }
        "br" => {
            let clear = match get("clear")?.trim().to_ascii_lowercase().as_str() {
                "left" => "left",
                "right" => "right",
                "all" | "both" => "both",
                _ => return None,
            };
            css.push_str(&format!("clear:{clear};"));
        }
        _ => return None,
    }
    (!css.is_empty()).then_some(css)
}

/// The document's `<body>`.
fn body_of(arena: &Arena) -> Option<NodeId> {
    let is = |id: &NodeId, local: &str| {
        arena
            .get(*id)
            .and_then(px_dom::Node::element_name)
            .is_some_and(|q| q.ns == html5ever::ns!(html) && &*q.local == local)
    };
    let root = arena.child_ids(arena.document()).find(|c| is(c, "html"))?;
    arena.child_ids(root).find(|c| is(c, "body"))
}

/// HTML's "rules for parsing a legacy font size".
fn font_size(value: &str) -> Option<&'static str> {
    let v = value.trim();
    let (by, digits) = match v.as_bytes().first()? {
        b'+' => (Some(1), &v[1..]),
        b'-' => (Some(-1), &v[1..]),
        _ => (None, v),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    let n = digits.parse::<i32>().ok()?.min(100);
    Some(match by.map_or(n, |s| 3 + s * n).clamp(1, 7) {
        1 => "x-small",
        2 => "small",
        3 => "medium",
        4 => "large",
        5 => "x-large",
        6 => "xx-large",
        _ => "xxx-large",
    })
}

/// A list of font names, each as a string: what an attribute says is not to be read as
/// anything else.
fn font_names(value: &str) -> Option<String> {
    let names: Vec<String> = value
        .split(',')
        .map(|n| n.trim().trim_matches(['"', '\'']))
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || " -_.".contains(c)))
        .map(|n| match n.to_ascii_lowercase().as_str() {
            g @ ("serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui") => {
                g.to_string()
            }
            _ => format!("\"{n}\""),
        })
        .collect();
    (!names.is_empty()).then(|| names.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn css_of(html: &str, tag: &str) -> Option<String> {
        let dom = px_dom::parse(html);
        let arena = dom.arena;
        let doc = arena.document();
        let id = arena
            .descendants(doc)
            .find(|n| {
                arena
                    .get(*n)
                    .and_then(|x| x.element_name())
                    .is_some_and(|q| &*q.local == tag)
            })
            .expect("element");
        css_for(&arena, id)
    }

    #[test]
    fn what_a_drawing_leaves_open_ends_with_the_value() {
        let of = |fill: &str| css_of(&format!("<svg><rect fill='{fill}' opacity=.5>"), "rect");
        let css = of("rgba(1,2,3,.4").unwrap();
        assert_eq!(css, "fill:rgba(1,2,3,.4);opacity:.5;");
        assert_eq!(of("url(\"#a").unwrap(), "fill:url(\"#a\");opacity:.5;");
        for bad in ["red)", "a[)", "/* red", "red\\"] {
            assert_eq!(of(bad).unwrap(), "opacity:.5;", "{bad}");
        }
    }

    #[test]
    fn hints_table_border_and_spacing() {
        let css = css_of("<table border=3 cellspacing=5 width=50%><tr><td>x", "table").unwrap();
        assert!(css.contains("border-width:3px;border-style:outset"));
        assert!(css.contains("border-spacing:5px"));
        assert!(css.contains("width:50%"));
    }

    #[test]
    fn hints_cellpadding_reaches_the_cell() {
        let css = css_of("<table cellpadding=7><tr><td>x", "td").unwrap();
        assert!(css.contains("padding:7px"));
    }

    #[test]
    fn hints_default_cell_padding_is_one_pixel() {
        let css = css_of("<table><tr><td>x", "td").unwrap();
        assert!(css.contains("padding:1px"));
    }

    #[test]
    fn hints_a_bordered_table_borders_its_cells() {
        let css = css_of("<table border=1><tr><td>x", "td").unwrap();
        assert!(css.contains("border-style:inset"));
    }

    #[test]
    fn hints_a_background_is_an_address_and_nothing_else() {
        let css = |v: &str| css_of(&format!("<body background='{v}'>x"), "body");
        let of = |v: &str| css(v).unwrap_or_default();
        assert_eq!(of("a b.gif"), "background-image:url(\"a b.gif\");");
        assert_eq!(
            of("\"); color: red; \\"),
            "background-image:url(\"\\\"); color: red; \\\\\");"
        );
        assert_eq!(of(" "), "");
    }

    #[test]
    fn hints_bgcolor_accepts_bare_hex() {
        let css = css_of("<table bgcolor=ff0000><tr><td>x", "table").unwrap();
        assert!(css.contains("background-color:#ff0000"));
    }

    #[test]
    fn hints_of_a_frameset() {
        let css = |h: &str| css_of(h, "frameset").unwrap();
        let both = |rows: &str, cols: &str| {
            format!("display:grid;grid-template-rows:{rows};grid-template-columns:{cols};")
        };
        let one = "minmax(0,1fr)";
        assert_eq!(
            css("<frameset rows='80, *,2*,10%' border=0>"),
            both("80px minmax(0,1fr) minmax(0,2fr) 10%", one)
        );
        // What has nothing beside it that takes the rest is shared out.
        assert_eq!(
            css("<frameset cols='100,300'>"),
            both(one, "minmax(0,100fr) minmax(0,300fr)") + "gap:4px;"
        );
        assert_eq!(
            css("<frameset cols='100,30%,20%,' framespacing=0>"),
            both(one, "100px minmax(0,30fr) minmax(0,20fr)")
        );
        assert_eq!(css("<frameset><frame frameborder=no>"), both(one, one));
        assert_eq!(
            css("<frameset cols=',;)x' frameborder=0>"),
            both(one, "minmax(0,1fr) 0px")
        );
    }

    #[test]
    fn hints_of_old_markup() {
        let css = |h: &str, t: &str| css_of(h, t).unwrap_or_default();
        assert_eq!(
            css("<font color=red size=+2 face='Comic Sans, serif'>x", "font"),
            "color:red;font-family:\"Comic Sans\",serif;font-size:x-large;"
        );
        assert_eq!(css("<font size=9>x", "font"), "font-size:xxx-large;");
        assert_eq!(css("<font size=-9>x", "font"), "font-size:x-small;");
        // What an attribute says cannot end the declaration it is in.
        assert_eq!(css("<font face='a\";color:red' size=x>x", "font"), "");
        let body = "<body bgcolor=#ffe text=111111 link=#0a0 marginheight=3><a href=x>x</a>";
        assert_eq!(
            css(body, "body"),
            "background-color:#ffe;margin-top:3px;margin-bottom:3px;color:#111111;"
        );
        assert_eq!(css(body, "a"), "color:#0a0;");
        assert_eq!(css("<body link=red><a name=x>x</a>", "a"), "");
        assert_eq!(css("<br clear=all>", "br"), "clear:both;");
        assert_eq!(
            css("<img hspace=4 border=1>", "img"),
            "margin-left:4px;margin-right:4px;border:1px solid;"
        );
        assert_eq!(
            css("<hr noshade size=5 width=50% align=left>", "hr"),
            "margin-left:0;margin-right:auto;border-style:solid;border-width:2.5px;width:50%;"
        );
        assert!(css("<table><tr><td align=center>x", "td").contains("text-align:-webkit-center;"));
        let shape = "<svg><rect transform-origin='100 50%' transform-box='fill-box'/></svg>";
        let shape = css(shape, "rect");
        assert!(shape.contains("transform-origin:100px 50%;"), "{shape}");
    }
}
