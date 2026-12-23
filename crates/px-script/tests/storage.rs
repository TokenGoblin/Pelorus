//! `localStorage` and `sessionStorage`, as a page's scripts have them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod page;

use page::Page;
use px_script::Ask;
use px_websec::storage::{Change, Store};

fn set(name: &str, value: &str) -> Change {
    Change::Set {
        name: name.into(),
        value: value.into(),
    }
}

/// What a page has asked to have kept.
fn kept(p: &mut Page) -> Vec<(Store, Change)> {
    let asks = p.host.take_asks().into_iter();
    asks.filter_map(|a| match a {
        Ask::Keep { store, change } => Some((store, change)),
        _ => None,
    })
    .collect()
}

#[test]
fn an_area_is_an_object_with_its_items_on_it() {
    let mut p = Page::new("<p>");
    let js = "const s = localStorage; s.setItem('b', 1); s.a = { toString: () => 'two' };\
              s['three words here'] = null;\
              const out = [s.length, s.getItem('b'), s.b, s.a, s.none, s.getItem('none'), s.key(0),\
                s.key(9), 'a' in s, 'none' in s, Object.keys(s).join('/'), JSON.stringify(s)];\
              delete s.a; s.removeItem('none');\
              out.push(s.length, String(s), s === window.localStorage, s === sessionStorage,\
                sessionStorage.length); out.map(String).join()";
    assert_eq!(
        p.run(js),
        "3,1,1,two,,null,a,,true,false,a/b/three words here,\
         {\"a\":\"two\",\"b\":\"1\",\"three words here\":\"null\"},\
         2,[object Storage],true,false,0"
            .replace("two,,null,a,,", "two,undefined,null,a,null,")
    );
    let done = kept(&mut p);
    assert_eq!(
        done,
        [
            (Store::Site, set("b", "1")),
            (Store::Site, set("a", "two")),
            (Store::Site, set("three words here", "null")),
            (Store::Site, Change::Remove { name: "a".into() }),
        ]
    );
    // What it is called like stays what it is.
    let js = "sessionStorage.setItem('length', 'x'); sessionStorage.setItem('clear', 'y');\
              const was = [sessionStorage.length, sessionStorage.getItem('length'),\
              typeof sessionStorage.clear]; sessionStorage.clear();\
              was.concat(sessionStorage.length).join()";
    assert_eq!(p.run(js), "2,x,function,0");
    assert_eq!(kept(&mut p).last(), Some(&(Store::Tab, Change::Clear)));
}

#[test]
fn there_is_only_so_much_room() {
    let mut p = Page::new("<p>");
    let js = "const big = 'x'.repeat(1 << 20); let n = 0, why;\
              try { for (;;) { localStorage['k' + n] = big; n++ } } catch (e) { why = e }\
              [n, why.name, why instanceof DOMException, localStorage.length].join()";
    assert_eq!(p.run(js), "4,QuotaExceededError,true,4");
    assert_eq!(kept(&mut p).len(), 4);
    assert_eq!(p.run("localStorage.setItem('k0', big); 'same'"), "same");
    assert!(kept(&mut p).is_empty(), "nothing was changed");
}

#[test]
fn others_change_it_and_the_page_is_told() {
    let mut p = Page::new("<p>");
    p.run(
        "var seen = []; localStorage.a = 'mine'; onstorage = e => seen.push([e.key, e.oldValue,\
         e.newValue, e.url, e.storageArea === localStorage, e.isTrusted, localStorage.a].join())",
    );
    let there = "https://example.com/there";
    // This page's own is not in the order yet, so what comes before it is nothing.
    p.host
        .storage_changed(Store::Site, &set("a", "theirs"), there, true);
    p.host
        .storage_changed(Store::Site, &set("b", "theirs"), there, true);
    assert_eq!(
        p.run("seen.splice(0).join(';')"),
        format!("b,,theirs,{there},true,true,mine")
    );
    p.host
        .storage_changed(Store::Site, &Change::Clear, there, true);
    assert_eq!(
        p.run("seen.splice(0).join(';')"),
        format!(",,,{there},true,true,mine")
    );
    assert_eq!(p.run("localStorage.length"), "1");
    p.host.had_its_turn(Store::Site);
    p.host
        .storage_changed(Store::Site, &set("a", "theirs"), there, true);
    assert_eq!(
        p.run("seen.splice(0).join(';')"),
        format!("a,mine,theirs,{there},true,true,theirs")
    );
    // One that is put aside has it and is not told.
    p.host
        .storage_changed(Store::Site, &Change::Clear, there, false);
    assert_eq!(p.run("[seen.length, localStorage.length].join()"), "0,0");
    // What is done about it is not told again.
    p.host
        .storage_changed(Store::Site, &Change::Clear, there, true);
    assert_eq!(p.run("seen.length"), "0");
}

#[test]
fn a_script_makes_the_event() {
    let mut p = Page::new("<p>");
    let js = "const e = new StorageEvent('storage', { key: 'k', newValue: 'v', url: 'u',\
              storageArea: sessionStorage }); [e.key, e.oldValue, e.newValue, e.url,\
              e.storageArea === sessionStorage, document.createEvent('StorageEvent').key].join()";
    assert_eq!(p.run(js), "k,,v,u,true,");
}
