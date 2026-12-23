#![no_main]

//! XPath from a page, on a document from a page. Beyond "no panic": whatever is found is in
//! the document, each node is found once, and the work has an end.

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use px_dom::xpath::{Expression, Found, Value};

const MAX_WORK: u64 = 50_000;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (expression, markup) = text.split_once('\n').unwrap_or((&text, "<p id=a>1<b>2"));
    let Ok(mut e) = Expression::read(expression) else {
        return;
    };
    for prefix in e.prefixes() {
        e.give(prefix, "http://www.w3.org/2000/svg".to_owned());
    }
    let arena = px_dom::parse(markup).arena;
    let nodes: Vec<_> = arena.descendants(arena.document()).collect();
    for from in [nodes.first(), nodes.last()].into_iter().flatten() {
        if let Ok(value) = e.at_within(&arena, &Found::Node(*from), MAX_WORK) {
            let _ = (value.text(&arena), value.number(&arena));
            if let Value::Nodes(found) = value {
                let once: HashSet<_> = found.iter().collect();
                assert_eq!(once.len(), found.len());
                assert!(found.iter().all(|f| nodes.contains(&f.node())));
            }
        }
    }
});
