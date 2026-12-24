//! The `pattern` of a form field: a regular expression of script, asked about what a reader
//! typed. It is asked with no page at hand, and so also where scripts do not run.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;

use boa_engine::object::builtins::JsRegExp;
use boa_engine::{Context, JsString};

/// How many patterns are kept ready. Fields are asked about with every key.
const MOST: usize = 64;

#[derive(Default)]
struct Ready {
    context: Option<Context>,
    /// `None` for one that is no expression.
    known: HashMap<String, Option<JsRegExp>>,
}

thread_local! {
    /// Never dropped. The engine keeps its objects in a place of the thread as well, and when
    /// a thread ends that may go first: dropping these after it would write to what is no
    /// longer there.
    static READY: ManuallyDrop<RefCell<Ready>> = ManuallyDrop::default();
}

/// Whether all of `text` is as `pattern` says. One that cannot be read asks for nothing
/// (HTML "compiled pattern regular expression").
#[must_use]
pub fn fits(pattern: &str, text: &str) -> bool {
    READY.with(|ready| {
        let ready = &mut *ready.borrow_mut();
        let context = ready.context.get_or_insert_with(Context::default);
        if ready.known.len() >= MOST && !ready.known.contains_key(pattern) {
            ready.known.clear();
        }
        let made = ready.known.entry(pattern.to_owned()).or_insert_with(|| {
            let mut read = |text: String| {
                JsRegExp::new(JsString::from(text), JsString::from("v"), context).ok()
            };
            // By itself first: `a)|(b` is none, whatever is put around it.
            read(pattern.to_owned())?;
            read(format!("^(?:{pattern})$"))
        });
        let Some(made) = made else { return true };
        made.test(JsString::from(text), context).unwrap_or(true)
    })
}

#[cfg(test)]
mod tests {
    use super::fits;

    #[test]
    fn all_of_a_text_is_as_its_pattern_says_or_the_pattern_says_nothing() {
        for (pattern, text, does) in [
            ("[0-9]{5}(-[0-9]{4})?", "84043", true),
            ("[0-9]{5}(-[0-9]{4})?", "84043-1234", true),
            ("[0-9]{5}(-[0-9]{4})?", "8404", false),
            ("[0-9]{5}", "x84043", false),
            ("a|b", "ab", false),
            (r"\d+", "12", true),
            (r"(?=.*[A-Z])(?=.*\d).{8,}", "Password1", true),
            (r"(?=.*[A-Z])(?=.*\d).{8,}", "password1", false),
            ("[A-Za-zÀ-ž' -]+", "Zoë", true),
            (r"\p{L}+", "Zoë", true),
            // No expression, and one that only looks like one with something around it.
            ("[", "x", true),
            ("a)|(b", "x", true),
        ] {
            assert_eq!(fits(pattern, text), does, "{pattern} {text}");
        }
        for n in 0..200 {
            assert!(fits(&format!("a{{{n}}}"), &"a".repeat(n)));
        }
    }
}
