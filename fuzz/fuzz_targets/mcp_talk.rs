#![no_main]

//! What a program that uses the browser says (ADR 078): JSON-RPC by the line, from
//! anybody who can run a program. However it is cut up on the way, what is made of it is
//! the same, and whatever is answered is one line of JSON.
//!
//! The first byte says how it is cut.

use libfuzzer_sys::fuzz_target;
use px_ipc::mcp::Outcome;
use px_mcp::json::Value;
use px_mcp::talk::{Out, Talk};

fn is_a_line(text: &str) {
    let line = text.strip_suffix('\n').expect("a line");
    assert!(!line.contains('\n'));
    assert!(Value::parse(line.as_bytes()).is_some(), "{line}");
}

fn hear(data: &[u8], cut: usize) -> Vec<Out> {
    let mut talk = Talk::new();
    let mut all = Vec::new();
    for piece in data.chunks(cut) {
        all.extend(talk.hear(piece));
        if all.last() == Some(&Out::HangUp) {
            return all;
        }
    }
    for out in &all {
        match out {
            Out::Says(text) => is_a_line(text),
            // Whatever it asks for is done, and said once.
            Out::Asks(act, _) => {
                if let Some(text) = talk.did(*act, Outcome::Done) {
                    is_a_line(&text);
                }
                assert_eq!(talk.did(*act, Outcome::Done), None);
            }
            _ => {}
        }
    }
    all
}

fuzz_target!(|data: &[u8]| {
    let Some((&how, data)) = data.split_first() else {
        return;
    };
    assert_eq!(hear(data, data.len().max(1)), hear(data, usize::from(how) + 1));
});
