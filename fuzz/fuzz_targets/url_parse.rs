#![no_main]

//! Addresses a page wrote, through the URL type the security policies use and
//! through the `data:` URL processor.
//!
//! Two properties beyond "no panic". A parsed URL serialises to text that parses
//! back to the same URL: `filter_parse` found that a trailing control character
//! broke this, and every policy that compares a URL with one it parsed earlier
//! depends on it. And a decoded `data:` body never exceeds the caller's limit.

use libfuzzer_sys::fuzz_target;
use px_net::data_url;
use px_websec::origin::Url;

const MAX_BODY: usize = 256;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    for candidate in [text.clone().into_owned(), format!("https://a.test/{text}")] {
        if let Some(u) = Url::parse(&candidate) {
            // `None` only when encoding took it past the length limit.
            if let Some(again) = Url::parse(&u.serialize(false)) {
                assert_eq!(again, u);
            }
        }
    }
    if let Some(d) = data_url::decode(&format!("data:{text}"), MAX_BODY) {
        assert!(d.body.len() <= MAX_BODY);
        assert!(d.essence.contains('/'));
    }
});
