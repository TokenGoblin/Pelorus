//! The patterns that a program has used, made ready for looking.

use std::rc::Rc;

use boa_parser::lexer::regex::RegExpFlags;
use regress::Regex;
use rustc_hash::FxHashMap;

use crate::JsString;

/// As many as are kept. A program that makes patterns from what it is given has no end of them.
const MOST: usize = 512;

/// A pattern and its flags, as they are written.
type Written = (JsString, JsString);

/// What was made of patterns, by how they are written.
#[derive(Debug, Default)]
pub(crate) struct KnownPatterns(FxHashMap<Written, (Rc<Regex>, RegExpFlags)>);

impl KnownPatterns {
    pub(crate) fn get(&self, written: &Written) -> Option<&(Rc<Regex>, RegExpFlags)> {
        self.0.get(written)
    }

    pub(crate) fn put(&mut self, written: Written, made: (Rc<Regex>, RegExpFlags)) {
        if self.0.len() >= MOST {
            self.0.clear();
        }
        self.0.insert(written, made);
    }
}
