//! `src/dom/host.rs` and `src/dom/boa.rs` are what `px-bindgen` makes of
//! `crates/px-bindings/idl`: they are checked in so that a build runs no generator, and
//! this says when somebody changed one side alone.
//!
//! ```text
//! cargo run -p px-bindings --bin px-bindgen -- --out crates/px-script/src/dom/host.rs \
//!     --boa-out crates/px-script/src/dom/boa.rs crates/px-bindings/idl
//! ```

use std::path::Path;

use px_bindings::emit::{BoaGlueEmitter, RustHostEmitter};
use px_bindings::resolve::BuildOptions;

#[test]
fn the_glue_is_what_the_idl_makes() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let idl = here.join("../px-bindings/idl");
    let mut files: Vec<_> = std::fs::read_dir(idl)
        .expect("the IDL")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "idl"))
        .collect();
    files.sort();
    let sources: Vec<(String, String)> = files
        .iter()
        .map(|p| (p.display().to_string(), read(p)))
        .collect();
    let opts = BuildOptions {
        require_exposed: true,
    };
    let made = px_bindings::generate(&sources, opts, &[&RustHostEmitter, &BoaGlueEmitter])
        .expect("no error in the IDL");
    assert_eq!(made.len(), 2);
    for file in made {
        let name = if file.path == "boa.rs" {
            "boa.rs"
        } else {
            "host.rs"
        };
        let there = read(&here.join("src/dom").join(name));
        assert!(
            there == file.contents,
            "{name} is not what the IDL makes: run px-bindgen"
        );
    }
}

#[cfg(test)]
fn read(p: &Path) -> String {
    std::fs::read_to_string(p)
        .expect("a file")
        .replace("\r\n", "\n")
}
