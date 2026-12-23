#![no_main]

//! A value that a page sends one of another site (ADR 065), as the process that gets it
//! reads it. Whatever is read is written the same, what names something names something that
//! is there, and nothing panics or allocates more than there is.

use libfuzzer_sys::fuzz_target;
use px_websec::parcel::{Item, from_bytes, to_bytes};

fuzz_target!(|data: &[u8]| {
    let Some(items) = from_bytes(data) else {
        return;
    };
    let again = to_bytes(&items);
    assert_eq!(again, data, "there are two ways to write it");
    for item in &items {
        if let Item::Map(all) = item {
            assert!(all.iter().all(|(k, v)| (*k.max(v) as usize) < items.len()));
        }
    }
});
