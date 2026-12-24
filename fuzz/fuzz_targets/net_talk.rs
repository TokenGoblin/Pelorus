#![no_main]

//! What a server says, read as it comes (ADR 064): HTTP framing and content codings
//! together, over a connection in the clear. However its bytes are cut up on the way, the
//! answer is the same, and there is one or there is none.
//!
//! The first byte says how they are cut and what was asked for.

use libfuzzer_sys::fuzz_target;
use px_net::talk::{Line, Out, Talk, Tell, Turn};
use px_net::transport::Cancel;

type Answer = Option<(px_net::http1::ResponseHead, Vec<u8>)>;

fn read(data: &[u8], cut: usize, bodiless: bool, decode: bool) -> Answer {
    let mut talk = Talk::new(None).expect("in the clear");
    let mut body = Vec::new();
    let mut out = |o| {
        if let Out::Body(b) = o {
            body.extend_from_slice(&b);
        }
        Ok(())
    };
    let cancel = Cancel::default();
    let mut tell = |t: Tell<'_>| talk.tell(t, &cancel, &mut out).ok();
    assert_eq!(tell(Tell::Begin), Some(Turn::Ready));
    let ask = Tell::Ask {
        request: b"GET / HTTP/1.1\r\n\r\n",
        bodiless,
    };
    assert_eq!(tell(ask), Some(Turn::More));
    let mut pieces = data.chunks(cut);
    let mut head = None;
    let mut turn = Turn::More;
    loop {
        turn = match turn {
            Turn::More => match pieces.next() {
                Some(p) => tell(Tell::Came(p))?,
                None => tell(Tell::Ended)?,
            },
            Turn::Head(h) => {
                head = Some(h);
                tell(Tell::Body { decode })?
            }
            Turn::Done { .. } => break,
            Turn::Ready | Turn::Many => unreachable!("nothing asks it twice"),
        };
    }
    head.map(|h| (h, body))
}

fuzz_target!(|data: &[u8]| {
    let Some((&how, data)) = data.split_first() else {
        return;
    };
    let (bodiless, decode) = (how & 1 != 0, how & 2 != 0);
    let whole = read(data, data.len().max(1), bodiless, decode);
    let cut = usize::from(how >> 2) + 1;
    assert_eq!(whole, read(data, cut, bodiless, decode));
});
