//! Files that are saved: whole or not there, never over another, marked on Windows.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use px_store::downloads::Part;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("px-downloads-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Dir(d)
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn save(d: &Dir, name: &str, body: &[u8]) -> PathBuf {
    let mut p = Part::begin(&d.0, name).unwrap();
    p.write_all(body).unwrap();
    p.keep().unwrap()
}

#[test]
fn a_file_has_its_name_when_it_is_whole() {
    let d = Dir::new("whole");
    let mut p = Part::begin(&d.0, "a.txt").unwrap();
    p.write_all(b"one ").unwrap();
    assert_eq!(d.names(), ["a.txt.part"]);
    p.write_all(b"two").unwrap();
    let path = p.keep().unwrap();
    assert_eq!(d.names(), ["a.txt"]);
    assert_eq!(fs::read(path).unwrap(), b"one two");
}

#[test]
fn one_that_is_given_up_leaves_nothing() {
    let d = Dir::new("given-up");
    let mut p = Part::begin(&d.0, "a.txt").unwrap();
    p.write_all(b"half").unwrap();
    drop(p);
    assert!(d.names().is_empty());
}

#[test]
fn nothing_is_written_over() {
    let d = Dir::new("over");
    save(&d, "a.txt", b"1");
    let both = Part::begin(&d.0, "a.txt").unwrap();
    save(&d, "a.txt", b"2");
    both.keep().unwrap();
    assert_eq!(d.names(), ["a (1).txt", "a (2).txt", "a.txt"]);
    assert_eq!(fs::read(d.0.join("a.txt")).unwrap(), b"1");
    assert_eq!(fs::read(d.0.join("a (1).txt")).unwrap(), b"2");
    // A folder of that name is in the way as a file is.
    fs::create_dir(d.0.join("b")).unwrap();
    assert_eq!(save(&d, "b", b"3"), d.0.join("b (1)"));
}

#[test]
fn a_name_is_not_a_way_out_of_the_folder() {
    let d = Dir::new("out");
    for name in [
        "../a", "..", ".", "", "a/b", "/a", "a\\b", "C:a", "a:b", "a\0",
    ] {
        assert!(Part::begin(&d.0, name).is_err(), "{name:?}");
    }
    assert!(!d.0.parent().unwrap().join("a.part").exists());
}

#[test]
#[cfg(unix)]
fn what_is_saved_cannot_be_run() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new("run");
    let path = save(&d, "a.sh", b"#!/bin/sh\n");
    assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o111, 0);
}

#[test]
#[cfg(windows)]
fn what_is_saved_is_marked_as_from_the_internet() {
    let d = Dir::new("mark");
    let path = save(&d, "a.exe", b"MZ");
    let mark = fs::read_to_string(format!("{}:Zone.Identifier", path.display())).unwrap();
    assert!(mark.contains("ZoneId=3"), "{mark}");
}
