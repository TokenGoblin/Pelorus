#![no_main]

//! The messages of a process that holds pages (ADR 057), both ways. The window decodes
//! what a process says that a site may have taken over. Anything that decodes must
//! re-encode to the same bytes; nothing may panic or allocate past the per-field caps.

use libfuzzer_sys::fuzz_target;
use px_ipc::page::{FromPage, ToPage};

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = px_ipc::decode_frame::<FromPage>(data) {
        let again = px_ipc::encode_frame(&message).expect("a decoded message re-encodes");
        assert_eq!(again, data, "decoding is not injective");
    }
    if let Ok(message) = px_ipc::decode_frame::<ToPage>(data) {
        let again = px_ipc::encode_frame(&message).expect("a decoded message re-encodes");
        assert_eq!(again, data, "decoding is not injective");
    }
});
