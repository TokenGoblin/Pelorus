//! XPath 1.0 on a document.

use px_dom::xpath::{Expression, Found, MAX_DEPTH, Refused, Value};
use px_dom::{Arena, NodeId, parse};

const PAGE: &str = "<!doctype html><html lang=en-GB><body><div id=a class=\"x y\"><p id=p1>One</p><!--note--><p id=p2 title=T>Two <b id=b>bold</b></p>\
    <ul id=u><li id=l1>1</li><li id=l2>2</li><li id=l3>3.5</li></ul></div><div id=c><p id=p3>Three</p><svg id=s><path id=pa d=M></path></svg></div>";

#[cfg(test)]
fn node(a: &Arena, id: &str) -> NodeId {
    let mut all = a.descendants(a.document());
    all.find(|n| a.attribute(*n, "id") == Some(id)).unwrap()
}

/// What an expression comes to: nodes by their ids, anything else by its text.
#[cfg(test)]
fn at(from: &str, expr: &str) -> String {
    let a = parse(PAGE).arena;
    let from = if from.is_empty() {
        a.document()
    } else {
        node(&a, from)
    };
    let mut e = match Expression::read(expr) {
        Ok(e) => e,
        Err(e) => return format!("{e:?}"),
    };
    e.give("svg".to_owned(), "http://www.w3.org/2000/svg".to_owned());
    match e.at(&a, &Found::Node(from)) {
        Ok(Value::Nodes(all)) => {
            let one = |n: &Found| match n {
                Found::Attribute(_, name) => format!("@{}", &*name.local),
                Found::Node(id) => match a.get(*id).and_then(|n| n.element_name()) {
                    Some(name) => a.attribute(*id, "id").unwrap_or(&*name.local).to_owned(),
                    None => format!("'{}'", n.text(&a)),
                },
            };
            all.iter().map(one).collect::<Vec<_>>().join(" ")
        }
        Ok(other) => other.text(&a),
        Err(e) => format!("{e:?}"),
    }
}

#[cfg(test)]
fn all(from: &str, checks: &[(&str, &str)]) {
    for (expr, expected) in checks {
        assert_eq!(at(from, expr), *expected, "{expr}");
    }
}

#[test]
fn paths_find_nodes() {
    all(
        "",
        &[
            ("//p", "p1 p2 p3"),
            ("//P", "p1 p2 p3"),
            ("/html/body/div", "a c"),
            ("//div[@id='c']/p", "p3"),
            ("//*[@class]", "a"),
            ("//li[2]", "l2"),
            ("//li[last()]", "l3"),
            ("//p[1]", "p1 p3"),
            ("(//p)[1]", "p1"),
            ("(//p)[last()]/..", "c"),
            ("//li[position() > 1]", "l2 l3"),
            ("//li[. > 1][1]", "l2"),
            ("//p[b]", "p2"),
            ("//p[contains(., 'o')]", "p2"),
            ("//b/ancestor::*", "html body a p2"),
            ("//b/ancestor::*[1]", "p2"),
            ("//b/ancestor-or-self::*[@id][2]", "p2"),
            ("//p/@title | //div/@id", "@id @title @id"),
            ("//comment()", "'note'"),
            ("//b/text()", "'bold'"),
            ("//svg", ""),
            ("//svg:svg", "s"),
            ("//svg:*/@d", "@d"),
            ("//*[name()='path']", "pa"),
            ("//*[local-name()='svg']/*", "pa"),
            ("id('b p1')", "p1 b"),
            ("id('u')/li[1]", "l1"),
            ("//p | //li | //p", "p1 p2 l1 l2 l3 p3"),
            ("//nothing", ""),
            ("//none:p", "Prefix"),
        ],
    );
    all(
        "l2",
        &[
            (".", "l2"),
            ("..", "u"),
            ("../li", "l1 l2 l3"),
            ("following-sibling::*", "l3"),
            ("preceding-sibling::node()", "l1"),
            ("following::*", "l3 c p3 s pa"),
            ("preceding::*", "head p1 p2 b l1"),
            ("preceding::*[1]", "l1"),
            ("preceding::p[1]", "p2"),
            ("parent::ul/child::li", "l1 l2 l3"),
            ("self::p", ""),
            ("descendant-or-self::li/text()", "'2'"),
            ("//li[. = current]", ""),
            (".//b", ""),
            ("@id/..", "l2"),
            ("attribute::id", "@id"),
            ("ancestor::div/@class", "@class"),
        ],
    );
}

#[test]
fn values_are_worked_out() {
    all(
        "p2",
        &[
            ("1 + 2 * 3", "7"),
            ("(1 + 2) * 3", "9"),
            ("10 - 3 - 2", "5"),
            ("7 mod 4 + 1 div 2", "3.5"),
            ("-1 - -1", "0"),
            ("--2", "2"),
            ("1 div 0", "Infinity"),
            ("'a' + 1", "NaN"),
            ("1 = 1.0", "true"),
            ("'1' = 1", "true"),
            ("true() = 'x'", "true"),
            ("2 > 1 and not(1 > 2)", "true"),
            ("1 > 2 or 2 <= 2", "true"),
            ("//li = 2", "true"),
            ("//li != 2", "true"),
            ("//li > 4", "false"),
            ("//none = //none", "false"),
            ("count(//li)", "3"),
            ("sum(//li)", "6.5"),
            ("string()", "Two bold"),
            ("string(@title)", "T"),
            ("string-length('h\u{e9}\u{1f600}')", "3"),
            ("concat('a', 1, true())", "a1true"),
            ("starts-with('abc', 'ab')", "true"),
            ("substring-before('1999/04', '/')", "1999"),
            ("substring-after('1999/04', '/')", "04"),
            ("substring('12345', 2, 3)", "234"),
            ("substring('12345', 1.5, 2.6)", "234"),
            ("substring('12345', 0, 3)", "12"),
            ("substring('12345', 2)", "2345"),
            ("normalize-space('  a  b ')", "a b"),
            ("translate('bar', 'abc', 'AB')", "BAr"),
            ("translate('--aaa--', 'abc-', 'ABC')", "AAA"),
            ("number(' 12.5 ')", "12.5"),
            ("number('1e3')", "NaN"),
            ("floor(-1.5)", "-2"),
            ("ceiling(1.2)", "2"),
            ("round(2.5)", "3"),
            ("round(-2.5)", "-2"),
            ("boolean(//li)", "true"),
            ("lang('en')", "true"),
            ("lang('e')", "false"),
            ("namespace-uri(//svg:svg)", "http://www.w3.org/2000/svg"),
            ("name(@title)", "title"),
            (".5", "0.5"),
        ],
    );
}

#[test]
fn what_is_no_expression_is_refused() {
    for bad in [
        "",
        "//",
        "//p[",
        "p]",
        "p[]",
        "nothing(1)",
        "count()",
        "count(1, 2)",
        "count('x')",
        "$x",
        "1 +",
        "'a",
        "a b",
        "child::",
        "wrong::p",
        "..p",
        "('a')/p",
        "a/1",
        "@",
        "p::x",
        "!",
        "1 | 2",
        "a:",
        "p/(a)",
    ] {
        assert_eq!(at("", bad), "Syntax", "{bad}");
    }
    let deep = |n: usize| format!("{}1{}", "(".repeat(n), ")".repeat(n));
    assert_eq!(at("", &deep(MAX_DEPTH - 1)), "1");
    assert_eq!(at("", &deep(MAX_DEPTH)), "TooMuch");
    assert_eq!(at("", &"1+".repeat(10_000)), "Syntax");
    assert_eq!(at("", &format!("{}1", "1+".repeat(10_000))), "10001");
    let long = format!("'{}'", "x".repeat(70_000));
    assert_eq!(Expression::read(&long).unwrap_err(), Refused::TooMuch);
}

#[test]
fn too_much_work_is_refused() {
    let page = format!("<div>{}</div>", "<i></i>".repeat(300));
    let a = parse(&page).arena;
    let e = Expression::read("//i[preceding::i[preceding::i]]").unwrap();
    assert_eq!(
        e.at_within(&a, &Found::Node(a.document()), 100_000),
        Err(Refused::TooMuch)
    );
}
