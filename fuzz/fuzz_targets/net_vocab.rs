#![no_main]

//! The messages of the process that reads what servers write (ADR 064), both ways. The
//! window decodes what a process says that a server may have taken over. Anything that
//! decodes must re-encode to the same bytes; nothing may panic or allocate past the
//! per-field caps. What the window then makes of an answer's head holds what the parser
//! promises of one.

use libfuzzer_sys::fuzz_target;
use px_ipc::net::{FromNet, ToNet};

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = px_ipc::decode_frame::<FromNet>(data) {
        let again = px_ipc::encode_frame(&message).expect("a decoded message re-encodes");
        assert_eq!(again, data, "decoding is not injective");
        if let FromNet::Turn { turn, .. } = message
            && let Some(px_net::talk::Turn::Head(head)) = px_net::apart::turn_of(turn)
        {
            for h in head.headers {
                assert!(!h.name.is_empty() && !h.value.contains(['\r', '\n', '\0']));
            }
        }
    }
    if let Ok(message) = px_ipc::decode_frame::<ToNet>(data) {
        let again = px_ipc::encode_frame(&message).expect("a decoded message re-encodes");
        assert_eq!(again, data, "decoding is not injective");
    }
});
