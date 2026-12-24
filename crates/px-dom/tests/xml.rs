#![allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

//! XML read and written again.

use px_dom::xml::{read_xml, xml_of};

fn again(text: &str) -> String {
    let arena = read_xml(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    let written = xml_of(&arena, arena.document());
    // What is written is read as the same.
    let second = read_xml(&written).unwrap_or_else(|e| panic!("{written}: {e}"));
    assert_eq!(xml_of(&second, second.document()), written);
    written
}

fn why(text: &str) -> String {
    match read_xml(text) {
        Ok(a) => panic!("{text} was read as {}", xml_of(&a, a.document())),
        Err(e) => e.to_string(),
    }
}

#[test]
fn what_is_read_is_written_the_same() {
    for text in [
        "<a/>",
        "<a><b/>c<!--d--><?e f?></a>",
        "<a b=\"1\" c=\"&amp;&lt;&quot;'\">&amp;&lt;&gt;\"</a>",
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>",
        "<a xmlns:x=\"y\" x:b=\"c\"><x:d/><e xmlns=\"z\"><f/></e></a>",
        "<rss version=\"2.0\"><channel><title>A &amp; B</title></channel></rss>",
        "<!DOCTYPE a PUBLIC \"b\" \"c\"><a/>",
        "<a xml:lang=\"en\"/>",
        "<\u{e9}l\u{e8}ve \u{e0}=\"\u{1f600}\"/>",
    ] {
        assert_eq!(again(text), text);
    }
    for (text, want) in [
        (
            "\u{feff}<?xml version='1.0' encoding=\"UTF-8\"?>\n<a >\r\n</a >\n",
            "<a>\n</a>",
        ),
        (
            "<a><![CDATA[<b> & ]]]]><![CDATA[>]]></a>",
            "<a>&lt;b&gt; &amp; ]]&gt;</a>",
        ),
        ("<a b='x\ny\tz&#10;' />", "<a b=\"x y z&#10;\"/>"),
        ("<a>&#65;&#x42;&apos;</a>", "<a>AB'</a>"),
        (
            "<!DOCTYPE svg [ <!-- - --> <!ENTITY s \"http://www.w3.org/2000/svg\"> <!ENTITY % p '>'> \
             <!ELEMENT a (b)> ]><svg xmlns=\"&s;\">&s;</svg>",
            "<!DOCTYPE svg><svg xmlns=\"http://www.w3.org/2000/svg\">http://www.w3.org/2000/svg</svg>",
        ),
        (
            "<p xmlns='http://www.w3.org/1999/xhtml'><br/><b/></p>",
            "<p xmlns=\"http://www.w3.org/1999/xhtml\"><br /><b></b></p>",
        ),
    ] {
        assert_eq!(again(text), want);
    }
}

#[test]
fn what_is_not_well_formed_is_not_read() {
    for (text, want) in [
        ("", "line 1, column 1: it ends too soon"),
        (
            "<a>\n  <b></a>",
            "line 2, column 6: the end of an element that is not open",
        ),
        ("<a><b></b>", "line 1, column 11: it ends too soon"),
        ("<a/><b/>", "line 1, column 6: a second root element"),
        (
            "<a/>x",
            "line 1, column 5: text outside of the root element",
        ),
        (
            "<a b=1/>",
            "line 1, column 6: there should be a quotation mark",
        ),
        (
            "<a b='1' b='2'/>",
            "line 1, column 17: an attribute that is there twice",
        ),
        ("<a>&nbsp;</a>", "line 1, column 4: a name for no text"),
        ("<a>&</a>", "line 1, column 4: an & that stands alone"),
        (
            "<a>&#0;</a>",
            "line 1, column 4: a character that XML does not have",
        ),
        (
            "<x:a/>",
            "line 1, column 7: a prefix that stands for nothing",
        ),
        ("<a b='<'/>", "line 1, column 9: a < in a value"),
        ("<br>", "line 1, column 5: it ends too soon"),
        (
            "<!DOCTYPE a [<!ENTITY b '&c;'>]><a>&b;</a>",
            "line 1, column 36: a name for no text",
        ),
    ] {
        assert_eq!(why(text), want, "{text}");
    }
    // Neither a text that says itself again and again nor one without an end is much work.
    let many = format!(
        "<!DOCTYPE a [<!ENTITY b '{}'>]><a>{}</a>",
        "x".repeat(9_000),
        "&b;".repeat(9_000)
    );
    assert!(why(&many).ends_with("it says itself too often"));
    assert!(why(&"<a>".repeat(5_000)).ends_with("more than one page may have"));
}

/// What a page has is HTML, and is written so that it can be read as XML.
#[test]
fn html_is_written_as_xml() {
    let dom = px_dom::parse(
        "<!doctype html><p title='a&nbsp;b'>x<br>y &amp; z<svg viewBox='0 0 1 1'><use xlink:href='#a' /></svg>\
         <template><i>t</i></template><script>a < b</script>",
    );
    let text = xml_of(&dom.arena, dom.document());
    assert_eq!(
        text,
        "<!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head><body>\
         <p title=\"a\u{a0}b\">x<br />y &amp; z<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\">\
         <use xmlns:xlink=\"http://www.w3.org/1999/xlink\" xlink:href=\"#a\"/></svg>\
         <template><i>t</i></template><script>a &lt; b</script></p></body></html>"
    );
    assert_eq!(again(&text), text);
}
