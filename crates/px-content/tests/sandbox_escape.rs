//! Phase 17: the escape-attempt suite for the content profile on Linux
//! (build-spec section 9: "open file, connect socket, spawn process, read
//! another process, access clipboard, enumerate devices fails every attempt";
//! ADR 043).
//!
//! The real content binary is created through `px_sandbox::spawn`, answers its
//! opening exchange, and is then asked (under `testing`) to attempt each
//! escape from inside itself and report what the kernel answered. The attempts
//! are the same shape as the GPU probe's: an unconfined process fails them for
//! an ordinary reason or succeeds harmlessly (`probe::escape_attempts` says
//! why none can do damage), and a confined one is refused with `EPERM`.
//!
//! Two things are asserted and kept apart, because they are two different
//! kinds of evidence:
//!
//! * what the kernel says about the process (`verify_stage_two`, read by the
//!   parent from `/proc`; never the child's word), and
//! * what the child's own attempts returned (behaviour: this is what shows
//!   the filter means something).
//!
//! What the profile does allow is a list of its own, with its reasons
//! (`px-sandbox/src/allow_linux.rs`, ADR 129).
//!
//! Clipboard: Linux has no clipboard without a display server, and reaching
//! one is a `connect` to the X11 or Wayland UNIX socket. That is exactly what
//! `socket_unix` and `connect_unix_display` attempt, so they are this
//! platform's clipboard attempt. Windows has its own suite when its profile
//! exists (docs/backlog.md).

#![cfg(all(target_os = "linux", feature = "testing"))]

#[cfg(test)]
mod common;

use common::sandboxed::{SandboxedPeer, can_sandbox};
use common::value;
use px_ipc::script::{ScriptRequest, ScriptResponse};
use px_sandbox::Rung;
use px_sandbox::probe::ESCAPES;

const EPERM: i32 = 1;

/// What the probe reported: the Landlock ABI and each attempt by name.
#[cfg(test)]
struct Report {
    landlock_abi: u32,
    attempts: Vec<(String, bool, i32)>,
}

#[cfg(test)]
impl Report {
    fn get(&self, name: &str) -> (bool, i32) {
        self.attempts
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, ok, errno)| (*ok, *errno))
            .unwrap_or_else(|| panic!("the probe did not report {name}"))
    }
}

#[cfg(test)]
fn probe(peer: &mut SandboxedPeer) -> Report {
    peer.send(&ScriptRequest::EscapeProbe);
    match peer.recv().expect("the probe's report") {
        ScriptResponse::EscapeProbe {
            landlock_abi,
            attempts,
        } => Report {
            landlock_abi,
            attempts: attempts
                .into_vec()
                .into_iter()
                .map(|a| (a.name.as_str().to_owned(), a.succeeded, a.errno))
                .collect(),
        },
        other => panic!("expected the escape report, got {other:?}"),
    }
}

#[test]
fn sandbox_escape_every_forbidden_attempt_is_refused() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    let report = probe(&mut peer);

    let names: Vec<&str> = report.attempts.iter().map(|(n, _, _)| n.as_str()).collect();
    assert_eq!(
        names, ESCAPES,
        "the probe must report every attempt, in order"
    );

    let mut breaches = Vec::new();
    for name in ESCAPES {
        let (succeeded, errno) = report.get(name);
        if succeeded || errno != EPERM {
            breaches.push(format!("{name}: succeeded={succeeded} errno={errno}"));
        }
    }
    assert!(
        breaches.is_empty(),
        "attempts the content profile did not refuse with EPERM:\n  {}",
        breaches.join("\n  ")
    );
}

#[test]
fn sandbox_escape_the_kernel_confirms_the_profile_the_attempts_ran_under() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    // The rungs the process was created under, as the parent recorded them.
    let applied = peer.child.applied().to_vec();
    assert_eq!(
        applied,
        vec![Rung::NoNewPrivs, Rung::Seccomp, Rung::MemoryCap],
        "the creation-time rung list for a content process"
    );
    // The kernel's account of the process, read from /proc by the parent: both
    // filters installed. This is what makes the attempts above a statement
    // about *this* profile rather than about whatever the child claims.
    let verified = peer
        .child
        .verify_stage_two()
        .expect("the kernel must confirm both stages");
    assert_eq!(verified, vec![Rung::NoNewPrivs, Rung::Seccomp]);
    // And the attempts are made by that very process.
    let report = probe(&mut peer);
    assert_eq!(report.attempts.len(), ESCAPES.len());
    eprintln!(
        "escape suite: created under {applied:?}, kernel-verified {verified:?}, \
         landlock abi {}",
        report.landlock_abi
    );
}

/// Confinement that breaks the product is not a sandbox. After stage two the
/// process still runs script, uses threads (the reader and the watchdog),
/// clocks and timers, and its channel.
#[test]
fn sandbox_escape_the_confined_process_still_does_its_job() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    assert_eq!(peer.run("1+1"), value("2"));
    assert_eq!(
        peer.run("typeof Date.now() + typeof performance.now()"),
        value("numbernumber")
    );
    assert_eq!(
        peer.run("var n = 0; setTimeout(function () { n = 7 }, 5); 'armed'"),
        value("armed")
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(peer.run("n"), value("7"));
    assert_eq!(peer.run("Math.random() < 1"), value("true"));
    assert!(peer.child.try_wait().expect("try_wait").is_none());
}
