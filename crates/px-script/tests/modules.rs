//! Module scripts: what they import is asked for, and they run once it is all there.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod page;

use std::collections::BTreeMap;

use page::Page;
use px_dom::NodeId;
use px_script::{Ask, How, Import};

/// Where the pages of these tests are.
const AT: &str = "https://example.com/dir/";

type Site = BTreeMap<&'static str, &'static str>;

#[cfg(test)]
struct Run {
    page: Page,
    site: Site,
    /// The scripts that are to run, in their order.
    due: Vec<(NodeId, u32)>,
    asked: Vec<Import>,
    /// What each script's element would be told.
    told: Vec<bool>,
}

#[cfg(test)]
impl Run {
    /// A page with these files beside it, whose scripts have not begun.
    fn new(html: &str, site: &[(&'static str, &'static str)]) -> Run {
        let mut page = Page::new(html);
        page.run("var log = []; onerror = m => { log.push('error: ' + m) }");
        Run {
            page,
            site: site.iter().copied().collect(),
            due: Vec::new(),
            asked: Vec::new(),
            told: Vec::new(),
        }
    }

    /// Begin with every module script of the markup, and go on until nothing is asked for.
    fn go(html: &str, site: &[(&'static str, &'static str)]) -> Run {
        let mut r = Run::new(html, site);
        let arena = r.page.arena.clone();
        let all: Vec<NodeId> = {
            let arena = arena.borrow();
            let all = arena.descendants(arena.document());
            all.filter(|n| arena.get(*n).unwrap().is_html("script"))
                .collect()
        };
        for node in all {
            let kind = px_script::kind_of_script(&arena.borrow(), node);
            match kind {
                px_script::ScriptKind::Module => {
                    r.due
                        .extend(r.page.host.begin_module(node).map(|id| (node, id)));
                }
                px_script::ScriptKind::ImportMap => {
                    let text = px_dom::text_of(&arena.borrow(), node);
                    r.page.host.add_import_map(&text);
                }
                _ => {}
            }
        }
        r.settle();
        r
    }

    /// Answer what is asked for, the last first, and run what can run.
    fn settle(&mut self) {
        loop {
            while !self.due.is_empty() && self.page.host.is_module_here(self.due[0].1) {
                let (_, id) = self.due.remove(0);
                let had = self.page.host.run_module(id);
                self.told.push(had);
            }
            let mut asks = self.page.host.take_asks();
            if asks.is_empty() {
                return;
            }
            while let Some(ask) = asks.pop() {
                match ask {
                    Ask::Module(import) => {
                        let path = import.address.strip_prefix(AT).unwrap_or("elsewhere");
                        let found = self.site.get(path).map(|text| {
                            // One that was moved is where it was moved to.
                            let at = import.address.replace("old/", "new/");
                            (*text, at)
                        });
                        let said = found.as_ref().map(|(t, at)| (*t, at.as_str()));
                        let host = &mut self.page.host;
                        host.module_came(&import.address, import.json, said);
                        self.asked.push(*import);
                    }
                    Ask::ModuleScript { node, id, .. } => self.due.push((node, id)),
                    _ => {}
                }
            }
        }
    }

    fn log(&mut self) -> String {
        self.page.run("log.splice(0).join(' ')")
    }
}

#[test]
fn a_graph_runs_once_from_its_leaves() {
    let mut r = Run::go(
        "<script type=module src=a.js></script><script type=module>\
         import { b } from './b.js'; import * as all from './a.js';\
         log.push('in ' + b + Object.keys(all) + (typeof this) + document.currentScript)</script>",
        &[
            (
                "a.js",
                "import './deep/c.js'; import { b } from './b.js'; log.push('a' + b); export const x = 1; export default 2",
            ),
            (
                "b.js",
                "import { x } from './a.js'; log.push('b'); export let b = 'B'; export const late = () => x",
            ),
            ("deep/c.js", "import '../b.js'; log.push('c')"),
        ],
    );
    assert_eq!(r.log(), "b c aB in Bdefault,xundefinednull");
    assert_eq!(r.told, [true, true]);
    assert_eq!(r.asked.len(), 3, "each is asked for once");
}

#[test]
fn what_is_wrong_is_told_and_what_is_missing_is_not_run() {
    let site = [
        ("ok.js", "log.push('ok')"),
        ("missing.js", "import './none.js'; log.push('no')"),
        ("wrong.js", "import './ok.js'; let let = 1"),
        ("name.js", "import { nope } from './ok.js'"),
        ("bare.js", "import 'react'"),
        ("throws.js", "import './ok.js'; throw new Error('oh')"),
    ];
    let run = |name: &str| {
        let mut r = Run::go(&format!("<script type=module src={name}></script>"), &site);
        (r.told[0], r.log())
    };
    assert_eq!(run("none.js"), (false, String::new()));
    assert_eq!(run("missing.js"), (false, String::new()));
    let (had, log) = run("wrong.js");
    assert!(
        had && log.starts_with("error: Uncaught SyntaxError"),
        "{log}"
    );
    let (had, log) = run("name.js");
    assert!(
        had && log.starts_with("error: Uncaught SyntaxError"),
        "{log}"
    );
    let (had, log) = run("bare.js");
    assert!(
        had && log.contains("TypeError") && log.contains("react"),
        "{log}"
    );
    assert_eq!(
        run("throws.js"),
        (true, "ok error: Uncaught Error: oh".into())
    );
}

#[test]
fn a_module_is_known_by_where_it_was_in_the_end() {
    let mut r = Run::go(
        "<script type=module src='old/m.js'></script>\
         <script type=module>log.push(import.meta.url)</script>",
        &[
            (
                "old/m.js",
                "import './n.js'; log.push(import.meta.url, import.meta.resolve('../x'))",
            ),
            ("new/n.js", "log.push('n')"),
        ],
    );
    assert_eq!(
        r.log(),
        "n https://example.com/dir/new/m.js https://example.com/dir/x \
         https://example.com/dir/page?q=1#top"
    );
}

#[test]
fn import_gives_a_promise_of_a_module() {
    let mut r = Run::go(
        "<script type=module>\
         const p = import('./a.js'); log.push('first'); const a = await p;\
         log.push(a.name, a === await import('./a.js'), a[Symbol.toStringTag]);\
         log.push(String((await import('./data.json', { with: { type: 'json' } })).default.k));\
         try { await import('./none.js') } catch (e) { log.push(e.name) }\
         try { await import('./none.js') } catch (e) { log.push(e.name) }\
         try { await import('bare') } catch (e) { log.push(e.name) }\
         try { await import('./throws.js') } catch (e) { log.push(e) }\
         try { await import('./x.css', { with: { type: 'css' } }) } catch (e) { log.push(e.name) }\
         log.push((await import('./later.js')).v)</script>",
        &[
            ("a.js", "import './b.js'; export const name = 'a'"),
            ("b.js", "log.push('b')"),
            ("data.json", "{\"k\":[1,2]}"),
            ("throws.js", "throw 'thrown'"),
            (
                "later.js",
                "export let v = 0; v = await new Promise(done => queueMicrotask(() => done(7)))",
            ),
        ],
    );
    assert_eq!(
        r.log(),
        "first b a true Module 1,2 TypeError TypeError TypeError thrown TypeError 7"
    );
    let json: Vec<_> = r.asked.iter().filter(|i| i.json).collect();
    assert_eq!(json.len(), 1);
    assert_eq!(json[0].address, "https://example.com/dir/data.json");
    // From a script that is none, and more than once before it is there.
    r.page.run(
        "Promise.all([import('./c.js'), import('./c.js'), import('./a.js')])\
         .then(all => log.push(all[0] === all[1], all[0].default, all[2].name))",
    );
    r.site.insert("c.js", "log.push('c'); export default 'C'");
    r.settle();
    assert_eq!(r.log(), "c true C a");
}

#[test]
fn an_import_map_says_what_names_are_for() {
    let mut r = Run::go(
        "<script type=importmap>{ \"imports\": { \"lib\": \"./lib/index.js\", \"lib/\": \"./lib/\",\
         \"/dir/moved.js\": \"./lib/x.js\", \"blocked\": null },\
         \"scopes\": { \"/dir/lib/\": { \"lib\": \"./other.js\" } } }</script>\
         <script type=importmap>{ \"imports\": { \"lib\": \"./never.js\", \"more\": \"./more.js\" } }</script>\
         <script type=module>import lib from 'lib'; import 'lib/x.js'; import './moved.js'; import 'more';\
         log.push(lib, import.meta.resolve('lib/y'));\
         try { import.meta.resolve('blocked') } catch (e) { log.push(e.name) }\
         try { import.meta.resolve('lib/../../up') } catch (e) { log.push(e.name) }</script>",
        &[
            (
                "lib/index.js",
                "import inner from 'lib'; export default 'lib+' + inner",
            ),
            ("lib/x.js", "log.push('x')"),
            ("other.js", "export default 'other'"),
            ("more.js", "log.push('more')"),
        ],
    );
    assert_eq!(
        r.log(),
        "x more lib+other https://example.com/dir/lib/y TypeError TypeError"
    );
    let mut r = Run::go("<script type=importmap>[</script>", &[]);
    assert!(r.log().starts_with("error: Uncaught SyntaxError"));
}

#[test]
fn a_script_puts_modules_into_the_page() {
    let mut r = Run::new("<body>", &[("a.js", "log.push('a')")]);
    r.page.run(
        "const s = document.createElement('script'); s.type = 'module'; s.src = 'a.js';\
         s.nonce = 'n'; s.crossOrigin; s.setAttribute('crossorigin', 'use-credentials');\
         document.body.append(s);\
         const t = document.createElement('script'); t.type = 'module';\
         t.textContent = \"import './a.js'; log.push('t')\"; document.body.append(t);\
         const u = document.createElement('script'); u.noModule = true; u.setAttribute('nomodule', '');\
         u.textContent = \"log.push('old')\"; document.body.append(u);\
         log.push(HTMLScriptElement.supports('module'))",
    );
    r.settle();
    assert_eq!(r.log(), "true a t");
    let how = How {
        nonce: Some("n".into()),
        cookies: true,
        parsed: false,
    };
    assert_eq!(r.asked.len(), 1);
    assert_eq!(r.asked[0].how, how);
}
