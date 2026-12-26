#![no_main]

//! Fuzz what a name server answers (ADR 133): the message comes from the network, and the
//! process of the window reads it.
//!
//! The first bytes choose the name that was asked for, so that an answer about that very name
//! is found quickly. What comes out is no more than what a message can hold.

use libfuzzer_sys::fuzz_target;
use px_net::dns::{RecordType, parse_aliases, parse_response};

fuzz_target!(|data: &[u8]| {
    let names = ["m.shop.example", "example.com", "a"];
    let Some((which, message)) = data.split_first() else {
        return;
    };
    let Some(name) = names.get(usize::from(*which) % names.len()) else {
        return;
    };
    if let Ok(behind) = parse_aliases(message, name) {
        assert!(behind.len() <= 64);
        assert!(behind.iter().all(|n| n.len() <= 255 * 3), "a name too long");
    }
    for kind in [RecordType::A, RecordType::Aaaa] {
        if let Ok(found) = parse_response(message, name, kind) {
            assert!(found.len() <= 64);
        }
    }
});
