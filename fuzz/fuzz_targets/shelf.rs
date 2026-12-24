#![no_main]

//! What a page did to a database of its site (ADR 084), as the window reads it. Whatever is
//! read is written the same, the window has what it was told and no more than it may, and
//! nothing panics or allocates more than there is.

use libfuzzer_sys::fuzz_target;
use px_websec::shelf::{Base, MAX_BYTES, from_bytes};

fuzz_target!(|data: &[u8]| {
    let Some(steps) = from_bytes(data) else {
        return;
    };
    let mut again = Vec::new();
    steps.iter().for_each(|s| s.to_bytes(&mut again));
    assert_eq!(again, data, "there are two ways to write it");
    let mut base = Base::default();
    for step in steps {
        if !base.apply(step) {
            return;
        }
        assert!(base.bytes() <= MAX_BYTES);
    }
    let mut copy = Base::default();
    assert!(base.steps().all(|s| copy.apply(s)));
    assert_eq!(copy, base, "a page that opens it gets it as it is");
});
