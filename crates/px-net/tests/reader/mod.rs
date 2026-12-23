//! The process that this crate is, as the window runs it.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use px_net::talk::{Here, Wire};
use px_shell::reader::Reader;

/// Whether this machine can sandbox at all. One that was promised to and cannot fails: a
/// silent skip looks like a pass.
pub fn can_sandbox() -> bool {
    if px_sandbox::detect().clears_floor() {
        return true;
    }
    assert!(
        std::env::var_os("PX_REQUIRE_SANDBOX").is_none(),
        "this machine does not clear the sandbox floor"
    );
    false
}

pub fn program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_px-net"))
}

/// What reads for the tests of a module: this process, or, when the module is of a test
/// that is called something with `apart`, one of its own.
pub fn wire(module: &str) -> Arc<dyn Wire> {
    let test = module.split("::").next().unwrap_or_default();
    if test.ends_with("_apart") && can_sandbox() {
        Arc::new(Reader::of(program()))
    } else {
        Arc::new(Here::default())
    }
}
