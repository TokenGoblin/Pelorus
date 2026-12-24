//! `cargo xtask start [address ...]` -- build the browser and open its window.
//!
//! A tool and no gate. It is made of programs that have to lie next to each other
//! (the window, what reads the network, what holds pages, and what speaks with programs
//! that use the browser), and building it takes the
//! pinned Python environment (ADR 023). Whoever wants to see it should not have to know
//! either. What follows the name of the tool goes to the window: `--private`, `--light`, an
//! address.

use crate::Gate;
use crate::pybuild;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAMS: &[&str] = &["px-shell", "px-content", "px-net", "px-mcp"];

/// Where cargo puts them, for a value of `CARGO_TARGET_DIR`.
fn window(root: &Path, target: Option<PathBuf>) -> PathBuf {
    let dir = root.join(target.unwrap_or_else(|| "target".into()));
    dir.join("release")
        .join(format!("px-shell{}", std::env::consts::EXE_SUFFIX))
}

pub fn run(g: &mut Gate, root: &Path, args: &[String]) {
    let python = match pybuild::ensure_pinned_python(root) {
        Ok(p) => p,
        Err(e) => return g.fail(e),
    };
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build.args(["build", "--release", "--locked"]);
    for p in PROGRAMS {
        build.args(["-p", p]);
    }
    build.current_dir(root);
    pybuild::apply_pin(&mut build, &python);
    g.info("building; the first time takes a while");
    if !build.status().is_ok_and(|s| s.success()) {
        return g.fail("it could not be built");
    }
    let program = window(
        root,
        std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from),
    );
    match Command::new(&program).args(args).status() {
        Ok(s) if s.success() => g.ok("closed"),
        Ok(s) => g.fail(format!("the window ended with {s}")),
        Err(e) => g.fail(format!("{} does not start: {e}", program.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_where_cargo_puts_it() {
        let root = Path::new("root");
        let name = format!("px-shell{}", std::env::consts::EXE_SUFFIX);
        let at = |d: &str| Path::new(d).join("release").join(&name);
        assert_eq!(window(root, None), root.join(at("target")));
        assert_eq!(window(root, Some("other".into())), root.join(at("other")));
        let whole = std::env::temp_dir();
        assert_eq!(
            window(root, Some(whole.clone())),
            whole.join("release").join(&name)
        );
    }
}
