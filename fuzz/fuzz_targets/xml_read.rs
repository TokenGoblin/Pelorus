#![no_main]

//! XML from a page. Beyond "no panic": what was read is written so that it is read as the
//! same again.

use libfuzzer_sys::fuzz_target;
use px_dom::xml::{read_xml, xml_of};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let Ok(arena) = read_xml(&text) else {
        return;
    };
    let written = xml_of(&arena, arena.document());
    let again = read_xml(&written).expect("what was written can be read");
    assert_eq!(xml_of(&again, again.document()), written);
});
