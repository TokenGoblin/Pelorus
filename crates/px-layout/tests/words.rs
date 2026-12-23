//! Words of a canvas are not drawn in this computer's fonts, but for characters that no
//! other has, and then that is said. On its own, because fonts are set for a whole process.

use px_layout::fontset;
use px_layout::text::set_web_fallback;
use px_layout::words::{set, style_of};
use px_text::sysfonts::GenericFamily;

#[test]
fn what_a_page_draws_does_not_say_which_computer_it_is_on() {
    set_web_fallback(true);
    let font = |family: &str| px_layout::text::resolve_font([family]);
    let before = style_of("20px serif", "normal").expect("a style");
    // A computer whose serif font is another one, which has a character the others lack.
    let there = font("Noto Sans Hebrew");
    fontset::set_system_generic(GenericFamily::Serif, Some(there));
    assert_eq!(style_of("20px serif", "normal").expect("a style"), before);
    assert_eq!(fontset::system_faces(GenericFamily::Serif).len(), 1);

    let plain = set("words", before);
    assert!(!plain.found && plain.glyphs.iter().all(|g| g.font == before.font));
    assert!(!set("\u{2603}", before).found);
    fontset::set_fallback(Some(Box::new(move |c, _, _| {
        (c == '\u{2604}').then_some(there)
    })));
    assert!(set("a \u{2604}", before).found);
    assert!(!set("words", before).found);
}
