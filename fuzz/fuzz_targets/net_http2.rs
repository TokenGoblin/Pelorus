#![no_main]

//! A server that speaks HTTP/2 (ADR 088), and a window that asks, takes and gives up as it
//! likes. Each answer has one head at most and one end, nothing comes after that, and what
//! is held of a body is never more than there was room for.
//!
//! What comes is frames, so that most of it gets past the first of them: a byte that says
//! what is next, and for a frame its kind, its flags, the number it is about, and how long it
//! is.

use std::collections::BTreeMap;

use libfuzzer_sys::fuzz_target;
use px_net::http2::{Event, ROOM, Session};

const GET: &[u8] = b"GET /a HTTP/1.1\r\nHost: a.example\r\nCookie: a=b\r\n\r\n";
const POST: &[u8] = b"POST /a HTTP/1.1\r\nHost: a.example\r\n\r\nsomething";

/// What the window knows of one that it asked for.
#[derive(Default)]
struct Answer {
    head: bool,
    /// Bytes of it that came and that nobody has taken.
    here: usize,
}

fuzz_target!(|data: &[u8]| {
    let mut data = data.iter().copied();
    let mut session = Session::new();
    let mut open: BTreeMap<u32, Answer> = BTreeMap::new();
    let mut next = 0;
    let mut over = false;
    // Most servers begin as they should.
    if data.next().is_some_and(|b| b > 7) {
        assert!(session.came(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).is_ok());
    }
    while let Some(what) = data.next() {
        let who = u32::from(what >> 4);
        let who = open.keys().nth(who as usize).copied();
        match (what & 15, who) {
            (0, _) if next < 200 => {
                let post = what & 16 != 0;
                session.ask(next, if post { POST } else { GET }, what & 32 != 0);
                open.insert(next, Answer::default());
                next += 1;
            }
            (1 | 2, Some(who)) if open[&who].head => session.body(who, what & 1 == 0),
            (3, Some(who)) => {
                let here = std::mem::take(&mut open.get_mut(&who).unwrap().here);
                session.took(who, here);
            }
            (4, Some(who)) => {
                session.close(who);
                open.remove(&who);
            }
            _ => {
                let mut byte = || data.next().unwrap_or(0);
                let (kind, flags, id, len) = (byte(), byte(), byte(), byte());
                let mut frame = vec![0, 0, len, kind, flags, 0, 0, 0, id];
                frame.extend((0..len).map(|_| byte()));
                over |= session.came(&frame).is_err();
            }
        }
        for (who, event) in session.take_events() {
            let Some(answer) = open.get_mut(&who) else {
                panic!("one that nobody waits for");
            };
            match event {
                Event::Head(head) => {
                    assert!((200..1000).contains(&head.status));
                    assert!(!std::mem::replace(&mut answer.head, true), "a second head");
                }
                Event::Body(b) => {
                    assert!(answer.head && !b.is_empty());
                    answer.here += b.len();
                }
                Event::Done => {
                    assert!(answer.head);
                    open.remove(&who);
                }
                Event::Failed(..) => {
                    open.remove(&who);
                }
            }
        }
        assert!(open.values().all(|a| a.here <= 2 * ROOM as usize));
        // Whatever we say is frames too.
        let out = session.take_out();
        let mut out = out.strip_prefix(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").unwrap_or(&out);
        while let Some((head, rest)) = out.split_first_chunk::<9>() {
            let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            assert!(len <= 16_384);
            out = &rest[len..];
        }
        assert!(out.is_empty());
        if over {
            assert!(open.is_empty() && session.is_leaving());
            return;
        }
    }
    session.end();
    for (who, _) in session.take_events() {
        assert!(open.remove(&who).is_some());
    }
    assert!(open.is_empty());
});
