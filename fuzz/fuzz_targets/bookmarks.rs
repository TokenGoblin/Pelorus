#![no_main]

//! A file with bookmarks that another browser wrote (ADR 106), or anything else that the
//! reader picks for one. Nothing in it makes the window panic, what comes is somewhere on the
//! web, and what the browser writes of it is read as the same.

use libfuzzer_sys::fuzz_target;
use px_store::places::Bookmarks;

fuzz_target!(|data: &[u8]| {
    let mut all = Bookmarks::default();
    let came = all.bring(&String::from_utf8_lossy(data));
    assert_eq!(came.new, all.list().len());
    let mut again = Bookmarks::default();
    assert_eq!(again.bring(&all.page()).new, came.new);
    // It is written folder by folder.
    for (one, other) in all.sorted().iter().zip(again.sorted()) {
        let start = one.url.get(..4).unwrap_or_default();
        assert!(start.eq_ignore_ascii_case("http"));
        assert_eq!(one.url, other.url);
        assert_eq!(one.folder, other.folder);
        let name = if one.title.is_empty() { &one.url } else { &one.title };
        // An address without a name is one without a name in the file too.
        assert!(other.title == *name || one.title.is_empty());
    }
});
