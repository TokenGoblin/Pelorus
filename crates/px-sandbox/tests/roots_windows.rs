//! Windows gets a root that it trusts and does not have at hand once it is asked (ADR 030).
//!
//! The first test needs a root to be missing and leaves the store of the machine with it, so
//! it is only run where the workflow `window` has taken it out before.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use px_sandbox::roots::{ask, platform_roots};

/// Of an authority whose own is in no store by itself, and that of who vouches for it.
const ISSUER: &[u8] = include_bytes!("data/an-issuer.der");
const ROOT: &[u8] = b"ISRG Root X1";

fn has_it() -> bool {
    let all = platform_roots().expect("the store");
    println!("{} roots for servers", all.len());
    all.iter()
        .any(|der| der.windows(ROOT.len()).any(|w| w == ROOT))
}

#[test]
#[ignore = "a root has to be taken out of the store first"]
fn roots_windows_gets_one_that_it_does_not_have_at_hand() {
    assert!(!has_it(), "it was to be taken out");
    ask(&[ISSUER.to_vec()]);
    assert!(has_it());
}

#[test]
fn roots_windows_what_is_no_certificate_or_nobodys_changes_nothing() {
    let before = platform_roots().expect("the store");
    ask(&[]);
    ask(&[vec![]]);
    ask(&[b"no certificate".to_vec(), ISSUER.to_vec()]);
    ask(&[include_bytes!("../../../tests/net/tls/server.der").to_vec()]);
    let after = platform_roots().expect("the store");
    assert_eq!(before.len(), after.len());
}
