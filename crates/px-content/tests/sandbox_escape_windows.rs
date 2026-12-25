//! What a content process cannot do on Windows (ADR 048, ADR 122): the counterpart of
//! `sandbox_escape.rs`, with the real binary under the real profile.
//!
//! The process itself is asked to open a file, a directory, a pipe, the registry, itself and
//! the browser, to use sockets that it still could make, and to start a program, and says what
//! Windows answered.
//! Beside that the parent asks Windows about the process, which is the one thing that the
//! process has no part in.
//!
//! Not covered: the clipboard and the desktop, which the job and the switched-off window
//! system keep from it (read back in `px-sandbox`).

// The helpers that ask are only in a build for tests, of this crate itself.
#![cfg(all(target_os = "windows", feature = "testing"))]

#[cfg(test)]
mod common;

use common::sandboxed::{SandboxedPeer, can_sandbox};
use common::{GENEROUS, value};
use px_ipc::script::{ScriptRequest, ScriptResponse};
use px_sandbox::Rung;
use px_sandbox::probe::WINDOWS_ESCAPES;

/// `ERROR_ACCESS_DENIED`.
#[cfg(test)]
const ACCESS_DENIED: i32 = 5;

/// `WSAETIMEDOUT`: what the filter of Windows takes away is dropped without a word, so a
/// connection that may not be made is one that nobody answers. The control is answered.
#[cfg(test)]
const NO_ANSWER: i32 = 10060;

#[test]
fn sandbox_escape_windows_the_real_content_binary_stays_alive_and_does_its_job() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    assert_eq!(peer.run("1+1"), value("2"));
    assert_eq!(
        peer.run("typeof Date.now() + typeof performance.now()"),
        value("numbernumber")
    );
    assert!(
        matches!(peer.child.try_wait(), Ok(None)),
        "the content process must still be running under the profile"
    );
}

#[test]
fn sandbox_escape_windows_the_creation_time_rungs_are_the_documented_ones() {
    if !can_sandbox() {
        return;
    }
    let peer = SandboxedPeer::spawn(1);
    assert_eq!(
        peer.child.applied(),
        [
            Rung::RestrictedToken,
            Rung::JobObject,
            Rung::LowIntegrity,
            Rung::Lockdown,
            Rung::MemoryCap
        ],
        "the Windows creation-time rung list for a content process"
    );
    assert!(
        peer.child.memory_limit().is_some(),
        "the job's commit limit was read back at spawn"
    );
}

/// What `probe::escape_attempts` tries from inside the process itself, all of which Windows
/// lets a process do that is not confined (the control is beside the probe).
#[test]
fn sandbox_escape_windows_every_attempt_is_refused() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    peer.send(&ScriptRequest::EscapeProbe);
    let attempts = match peer.recv() {
        Ok(ScriptResponse::EscapeProbe { attempts, .. }) => attempts.into_vec(),
        Err(e) => panic!("no report ({e:?}), it ended: {:?}", peer.child.wait()),
        other => panic!("expected the escape report, got {other:?}"),
    };
    let names: Vec<&str> = attempts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, WINDOWS_ESCAPES, "one answer to each, in order");
    let breaches: Vec<_> = attempts
        .iter()
        .filter(|a| {
            let silence = a.name.as_str() == "connect" && a.errno == NO_ANSWER;
            a.succeeded || (a.errno != ACCESS_DENIED && !silence)
        })
        .collect();
    assert!(breaches.is_empty(), "not refused: {breaches:?}");
    // And it goes on after that.
    assert_eq!(peer.run("1+1"), value("2"));
}

/// A process that is started has to start, each time.
#[test]
fn sandbox_escape_windows_it_starts_every_time() {
    if !can_sandbox() {
        return;
    }
    for _ in 0..40 {
        let mut peer = SandboxedPeer::spawn(1);
        assert_eq!(peer.run("1+1"), value("2"));
    }
}

/// What it opened with the token it started with stays open, so that has to be nothing much.
#[test]
fn sandbox_escape_windows_it_is_left_with_its_pipes() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    assert_eq!(peer.run("1+1"), value("2"));
    let all = peer.child.handles();
    for h in &all {
        println!("{h}");
    }
    assert!(all.iter().filter(|h| h.starts_with("File ")).count() >= 2);
    // Files are its pipes, devices of the system, and the folder that it was started in. Of keys
    // there are a few that Windows opens in every process.
    let bad: Vec<_> = all
        .iter()
        .filter(|h| {
            h.starts_with("Token ")
                || h.starts_with("Job ")
                || h.ends_with(" of another")
                || h.starts_with("File ") && h.contains('\\') && !h.ends_with(r"\System32")
                || h.contains(r"\REGISTRY\USER")
        })
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
}

/// Windows is asked, and not the process.
#[test]
fn sandbox_escape_windows_the_system_confirms_that_it_opens_nothing() {
    if !can_sandbox() {
        return;
    }
    let mut peer = SandboxedPeer::spawn(1);
    // It has said something, so it has been through its own start.
    assert_eq!(peer.run("1+1"), value("2"));
    let verified = peer.child.verify_stage_two().expect("confirmed");
    assert_eq!(verified, [Rung::Lockdown]);
    // It goes on with threads, clocks and random numbers.
    assert_eq!(
        peer.run("var n = 0; setTimeout(function () { n = 7 }, 5); 'armed'"),
        value("armed")
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(peer.run("n"), value("7"));
    assert_eq!(peer.run("Math.random() < 1"), value("true"));
    assert!(matches!(peer.child.try_wait(), Ok(None)));
}

/// A page that asks for ever more memory ends at the job's limit, and only that page: the
/// one beside it keeps what it has and goes on, and the next one starts as ever.
#[test]
fn sandbox_escape_windows_a_page_that_takes_ever_more_memory_ends_alone() {
    if !can_sandbox() {
        return;
    }
    let mut beside = SandboxedPeer::spawn(2);
    assert_eq!(beside.run("globalThis.k = 41; k"), value("41"));
    for (seed, source) in [
        (3, "var s = 'x'; for (;;) s += s;"),
        (4, "'x'.repeat(2**30).length"),
    ] {
        let mut peer = SandboxedPeer::spawn(seed);
        // The watchdog, which ends a page that is too long about something, is out of the way.
        peer.set_watchdog_ms(60_000);
        let death = peer.run_until_death(source, GENEROUS);
        assert_ne!(death.code, 0, "{source}: {death:?}");
        assert!(death.elapsed.as_secs() < 30, "{source}: {death:?}");
        println!("{source}: {death:?}");
    }
    assert_eq!(beside.run("k + 1"), value("42"));
    assert!(matches!(beside.child.try_wait(), Ok(None)));
    assert_eq!(SandboxedPeer::spawn(5).run("1+1"), value("2"));
}
