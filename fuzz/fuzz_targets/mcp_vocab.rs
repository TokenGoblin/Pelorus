#![no_main]

//! The messages of the process that speaks with programs that use the browser (ADR 078),
//! both ways. The window decodes what a process says that a program may have taken over.
//! Anything that decodes must re-encode to the same bytes; nothing may panic or allocate
//! past the per-field caps.

use libfuzzer_sys::fuzz_target;
use px_ipc::mcp::{FromMcp, ToMcp};

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = px_ipc::decode_frame::<FromMcp>(data) {
        let again = px_ipc::encode_frame(&message).expect("a decoded message re-encodes");
        assert_eq!(again, data, "decoding is not injective");
    }
    if let Ok(message) = px_ipc::decode_frame::<ToMcp>(data) {
        let again = px_ipc::encode_frame(&message).expect("a decoded message re-encodes");
        assert_eq!(again, data, "decoding is not injective");
    }
});
