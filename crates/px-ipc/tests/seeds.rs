#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What the fuzz target `page_vocab` starts from is still what it was made to be. A message
//! that is put between others moves those after it, and a seed that nobody can read any more
//! says nothing about it.

use px_ipc::page::{FromPage, ToPage};

/// `Shown { .. }` is `shown`, and `FaceBytes(..)` is `face-bytes`.
fn name_of(debug: &str) -> String {
    let name = debug.chars().take_while(char::is_ascii_alphanumeric);
    let mut out = String::new();
    for c in name {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[test]
fn every_seed_of_page_vocab_is_the_message_that_it_is_named_for() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fuzz/corpus/page_vocab");
    let mut seen = 0;
    for file in std::fs::read_dir(dir).expect("the seeds") {
        let path = file.expect("a seed").path();
        let bytes = std::fs::read(&path).expect("a seed");
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        // One that the fuzzer found has a number for a name.
        if file.len() == 40 {
            continue;
        }
        let from = px_ipc::decode_frame::<FromPage>(&bytes).map(|m| format!("{m:?}"));
        let to = px_ipc::decode_frame::<ToPage>(&bytes).map(|m| format!("{m:?}"));
        let Ok(message) = from.or(to) else {
            panic!("{file} is no message");
        };
        let name = name_of(&message);
        assert!(
            file.strip_prefix(&name)
                .is_some_and(|r| r.is_empty() || r.starts_with('-')),
            "{file} is a {name}"
        );
        seen += 1;
    }
    assert!(seen > 30, "{seen}");
}
