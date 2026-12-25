#![forbid(unsafe_code)]

//! The browser's own pages: plain HTML and CSS, authored in the brand palette,
//! drawn by our own engine.
//!
//! [`page`] returns the source of a page by name. The pages carry no script, no
//! external URL and no remote resource (a test enforces it), and each is one
//! self-contained file. Both colour schemes are in the page, behind
//! `prefers-color-scheme`.
//!
//! Where a page shows a value the browser knows at run time (the version, the
//! address that failed to load, the sandbox state), the element carries a
//! `data-field` attribute and a plain-words placeholder, so a caller can fill it
//! and a page opened without a caller still reads sensibly.

/// Names of every built-in page, in the order the `about:` index lists them.
pub const NAMES: &[&str] = &["newtab", "privacy", "version", "error"];

/// The page of a tab in which nothing is open.
pub const NEW_TAB: &str = include_str!("../pages/newtab.html");
/// What the browser keeps, what it sends, and what others can see.
pub const PRIVACY: &str = include_str!("../pages/privacy.html");
/// Which version it is.
pub const VERSION: &str = include_str!("../pages/version.html");
const ERROR: &str = include_str!("../pages/error.html");

/// The phase progress data the version page charts, as maintained in
/// `docs/progress.txt`. Included so a test can check the page against it.
pub const PROGRESS: &str = include_str!("../../../docs/progress.txt");

/// The HTML source of the built-in page `name`, or `None` for an unknown name.
///
/// `newtab`, `privacy`, `version` and `error`; see [`NAMES`]. A name is the part
/// after `about:`, so `about:privacy` is `page("privacy")`.
#[must_use]
pub fn page(name: &str) -> Option<&'static str> {
    match name {
        "newtab" => Some(NEW_TAB),
        "privacy" => Some(PRIVACY),
        "version" => Some(VERSION),
        "error" => Some(ERROR),
        _ => None,
    }
}

/// What the page of a new tab says, and in a window that keeps nothing.
const HINT: &str = "Type in the address bar. Nothing else is on this page.";
const PRIVATE_HINT: &str = "Type in the address bar. This window keeps nothing once you close \
     it: no history, no cookies, no tabs. Files that you save stay. Sites, and whoever runs your \
     network, can still see that you were there.";

/// One of these pages as a window shows it. A site is always told that the window is light,
/// since what it is says something of its reader; our own pages are as the window is.
#[must_use]
pub fn in_window(source: &str, dark: bool, private: bool) -> String {
    let mut out = source.to_string();
    if dark {
        out = out.replace("@media (prefers-color-scheme: dark)", "@media all");
    }
    if private {
        out = out.replace(HINT, PRIVATE_HINT);
    }
    out
}

/// A page that says one thing. Both are escaped.
#[must_use]
pub fn note(title: &str, text: &str) -> String {
    let head = ERROR.split_once("<main>").map_or("", |(head, _)| head);
    let title = escape_html(title);
    let head = match (head.split_once("<title>"), head.split_once("</title>")) {
        (Some((before, _)), Some((_, after))) => {
            format!("{before}<title>{title}</title>{after}")
        }
        _ => head.to_string(),
    };
    let text = escape_html(text);
    format!(
        "{head}<main>\n  <h1>{title}</h1>\n  <p class=\"lede\">{text}</p>\n</main>\n</body>\n</html>\n"
    )
}

/// What stands in a frame that has a file in it which is not shown here, such as a PDF: what it
/// is called, and a link that saves it.
#[must_use]
pub fn file_in_frame(name: &str, address: &str) -> String {
    let link = format!(
        "</p>\n  <p><a href=\"{}\" download>Save this file</a></p>\n</main>",
        escape_html(address)
    );
    let text = format!("It cannot be shown inside this page: {name}");
    note("A file", &text).replace("</p>\n</main>", &link)
}

/// The page that says who can be asked about `words`: each with a name and the address that
/// asks. All of it is escaped. Nothing is sent before one is picked (ADR 113).
#[must_use]
pub fn who_to_ask(words: &str, all: &[(String, String)]) -> String {
    use std::fmt::Write as _;
    let words: String = words.chars().take(120).collect();
    let page = note(
        "Search the web",
        &format!(
            "\u{201c}{words}\u{201d} is not an address. Pick who to ask about it. They see these \
             words and where you connect from. Nothing has been sent yet."
        ),
    );
    let mut list = String::from("  <section class=\"card\">\n    <h2>Ask</h2>\n");
    for (i, (name, url)) in all.iter().enumerate() {
        let last = if i + 1 == all.len() { " last" } else { "" };
        let _ = writeln!(
            list,
            "    <div class=\"info{last}\"><a href=\"{}\">{}</a></div>",
            escape_html(url),
            escape_html(name)
        );
    }
    list.push_str(
        "  </section>\n  <p class=\"lede\">They are in alphabetical order, and none of them pays \
         to be here. Settings can keep the one you pick, so that you are not asked again.</p>\n",
    );
    page.replace("</main>", &format!("{list}</main>"))
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The `error` page with its two run-time fields filled in: the address that
/// did not load and a short, calm reason. Both are escaped (the address came
/// from a page or the address bar and the reason may quote a server), and the
/// address is cut at 300 characters. The fixed sentence about the connection
/// is dropped, because the reason now says what happened.
#[must_use]
pub fn error_page(address: &str, reason: &str) -> String {
    let address: String = address.chars().take(300).collect();
    ERROR
        .replace(
            "The connection ended before the page arrived. Nothing from it was run.",
            "The reason is below. Nothing from the page was run.",
        )
        .replace(
            "data-field=\"address\">The address you asked for<",
            &format!("data-field=\"address\">{}<", escape_html(&address)),
        )
        .replace(
            "data-field=\"reason\">The connection was closed or refused<",
            &format!("data-field=\"reason\">{}<", escape_html(reason)),
        )
}

/// The same, of a site that may be there at `plain`, an address without encryption. Going there
/// is a link, and what it costs is said beside it (ADR 105).
#[must_use]
pub fn error_page_with_plain(address: &str, reason: &str, plain: &str) -> String {
    let plain = escape_html(plain);
    error_page(address, reason).replace(
        "  <section class=\"card\">\n    <h2>What you can try</h2>",
        &format!(
            "  <section class=\"card\">\n    <h2>It may be there without encryption</h2>\n    \
             <p class=\"tip\">Some old sites are. Whoever runs a network on the way could read \
             and change what such a page shows, and read what you enter.</p>\n    \
             <p><a href=\"{plain}\">Open {plain}</a></p>\n  </section>\n  \
             <section class=\"card\">\n    <h2>What you can try</h2>"
        ),
    )
}

#[cfg(test)]
mod error_page_tests {
    use super::{error_page, error_page_with_plain};

    #[test]
    fn the_plain_address_is_a_link_and_escaped() {
        let p = error_page_with_plain("https://x.test/", "Why", "http://x.test/?a=\"&b");
        assert!(p.contains("<a href=\"http://x.test/?a=&quot;&amp;b\">Open http"));
        assert!(!error_page("https://x.test/", "Why").contains("<a "));
    }

    #[test]
    fn a_page_is_as_the_window_is() {
        let new = super::NEW_TAB;
        assert_eq!(super::in_window(new, false, false), new);
        let dark = super::in_window(new, true, true);
        assert!(dark.contains("@media all") && !dark.contains("prefers-color-scheme"));
        assert!(dark.contains("keeps nothing") && !dark.contains("Nothing else is on"));
    }

    #[test]
    fn a_file_in_a_frame_has_a_link() {
        let p = super::file_in_frame("a<b.pdf", "https://x.test/a.pdf?a=\"&b");
        assert!(p.contains(": a&lt;b.pdf</p>"));
        assert!(p.contains("<a href=\"https://x.test/a.pdf?a=&quot;&amp;b\" download>"));
        assert_eq!(p.matches("</main>").count(), 1);
    }

    #[test]
    fn a_note_says_one_thing() {
        let p = super::note("Not <there>", "\u{201c}a&b\u{201d} is no address.");
        assert!(p.contains("<title>Not &lt;there&gt;</title>"));
        assert!(p.contains("a&amp;b"));
        assert!(!p.contains("What you can try") && p.ends_with("</html>\n"));
        assert_eq!(p.matches("<title>").count(), 1);
    }

    #[test]
    fn fields_are_filled_and_escaped() {
        let p = error_page("https://x.test/<b>", "It \"failed\" & stopped");
        assert!(p.contains("https://x.test/&lt;b&gt;"));
        assert!(p.contains("It &quot;failed&quot; &amp; stopped"));
        assert!(!p.contains("The address you asked for<"));
        assert!(!p.contains("<script"));
    }
}
