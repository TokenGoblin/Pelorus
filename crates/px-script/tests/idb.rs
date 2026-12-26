//! `indexedDB`, as a page's scripts have it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod page;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use page::Page;
use px_script::{Ask, Shelf, Step};
use px_websec::shelf::{Base, from_bytes, in_pieces};

/// What the window does: it has the databases, and tells the pages of the site.
#[derive(Default)]
struct Window {
    bases: Rc<RefCell<HashMap<String, Base>>>,
}

impl Window {
    fn page(&self) -> Page {
        let mut p = Page::new("<p>");
        assert_eq!(p.run(PRELUDE), "undefined");
        p
    }

    /// See to what the first of the pages asks, and tell the others.
    fn see_to(&self, pages: &mut [&mut Page], which: usize) -> bool {
        let asks = pages[which].host.take_asks();
        let any = !asks.is_empty();
        for ask in asks {
            match ask {
                Ask::Shelf { name } => {
                    let mut bases = self.bases.borrow_mut();
                    let all = in_pieces(bases.entry(name.clone()).or_default().steps(), 1 << 20);
                    let last = all.len() - 1;
                    for (i, steps) in all.iter().enumerate() {
                        let host = &mut pages[which].host;
                        host.shelf(&name, Shelf::Whole, steps, i == last);
                    }
                }
                Ask::Shelve { name, steps } => {
                    for steps in steps {
                        let mut bases = self.bases.borrow_mut();
                        let base = bases.entry(name.clone()).or_default();
                        for step in from_bytes(&steps).expect("steps") {
                            assert!(base.apply(step), "it is within the limits");
                        }
                        for (i, page) in pages.iter_mut().enumerate() {
                            if i != which {
                                page.host.shelf(&name, Shelf::Others, &steps, true);
                            }
                        }
                    }
                    let host = &mut pages[which].host;
                    host.shelf(&name, Shelf::Yours, &[], true);
                }
                _ => {}
            }
        }
        any
    }

    /// Until nobody has anything more to do.
    fn settle(&self, pages: &mut [&mut Page]) {
        for _ in 0..10_000 {
            let mut any = false;
            for i in 0..pages.len() {
                while pages[i].host.step() == Step::Ran {
                    any = true;
                }
                any |= self.see_to(pages, i);
                match pages[i].host.step() {
                    // It was time just now.
                    Step::Ran => any = true,
                    Step::Waiting(long) => {
                        any = true;
                        std::thread::sleep(long);
                    }
                    _ => {}
                }
            }
            if !any {
                return;
            }
        }
        panic!("it goes on for ever");
    }

    fn run(&self, js: &str) -> String {
        let mut p = self.page();
        p.run(js);
        self.settle(&mut [&mut p]);
        p.run("log.join('\\n')")
    }
}

#[test]
fn a_database_is_made_opened_changed_and_deleted() {
    let js = r#"
end((async () => {
  const r = indexedDB.open('a');
  say(r instanceof IDBOpenDBRequest, r instanceof IDBRequest, r.readyState, r.source, r.transaction,
    attempt(() => r.result), attempt(() => r.error));
  const db = await new Promise(y => {
    r.onupgradeneeded = e => {
      const d = r.result, t = r.transaction;
      say(e.type, e.oldVersion, e.newVersion, e instanceof IDBVersionChangeEvent, e.target === r, t.mode,
        d.version, r.readyState, t.db === d, d.name, e.bubbles, e.cancelable);
      const s = d.createObjectStore('s', { keyPath: 'id' });
      d.createObjectStore('auto', { autoIncrement: true });
      const i = s.createIndex('by', 'n');
      say([...d.objectStoreNames], [...t.objectStoreNames], s.name, s.keyPath, s.autoIncrement, [...s.indexNames],
        i.name, i.keyPath, i.unique, i.multiEntry, i.objectStore === s, s.transaction === t);
      say(attempt(() => d.createObjectStore('s')), attempt(() => d.createObjectStore('x', { keyPath: '1a' })),
        attempt(() => d.createObjectStore('x', { keyPath: '', autoIncrement: true })),
        attempt(() => d.createObjectStore('x', { keyPath: ['a'], autoIncrement: true })),
        attempt(() => d.deleteObjectStore('x')), attempt(() => s.createIndex('by', 'q')),
        attempt(() => s.createIndex('m', ['a'], { multiEntry: true })), attempt(() => s.deleteIndex('zz')),
        attempt(() => d.transaction('s')));
      t.oncomplete = () => say('made', r.transaction === t);
    };
    r.onsuccess = e => { say(e.type, e.bubbles, e.cancelable, e.constructor.name, r.transaction); y(r.result) };
  });
  say(db.version, [...db.objectStoreNames], db.objectStoreNames.contains('s'), db.objectStoreNames.item(1), db.objectStoreNames.length);
  say(attempt(() => db.createObjectStore('q')), attempt(() => db.transaction('nope')), attempt(() => db.transaction([])),
    attempt(() => db.transaction('s', 'versionchange')), attempt(() => db.transaction('s', 'odd')));
  const t = db.transaction(['s', 'auto', 's']);
  say(t.mode, [...t.objectStoreNames], t.objectStore('s') === t.objectStore('s'), attempt(() => t.objectStore('zz')),
    attempt(() => t.objectStore('s').put({ id: 1 })), attempt(() => t.objectStore('s').createIndex('u', 'u')));
  say(await done(t), attempt(() => t.objectStore('s')), attempt(() => t.abort()), attempt(() => db.transaction('s').commit()));
  db.close();
  say(attempt(() => db.transaction('s')));
  say(await ask(indexedDB.open('a', 1.5)).then(d => (d.close(), d.version)), attempt(() => indexedDB.open('a', 0)), attempt(() => indexedDB.open('a', -1)),
    attempt(() => indexedDB.open('a', 'x')));
  const two = await open('a', 5, (d, t, e) => { say('up', e.oldVersion, e.newVersion, [...t.objectStoreNames]); d.deleteObjectStore('auto');
     t.objectStore('s').deleteIndex('by') });
  say(two.version, [...two.objectStoreNames], [...two.transaction('s').objectStore('s').indexNames]);
  two.close();
  say(await no(indexedDB.open('a', 4)));
  const gone = await new Promise(y => { const r = indexedDB.deleteDatabase('a'); r.onsuccess = e => y([e.type, e.oldVersion, e.newVersion, r.result, e.constructor.name]) });
  say(gone);
  const again = await open('a', undefined, (d, t, e) => say('new', e.oldVersion, d.objectStoreNames.length));
  say(again.version);
})());
"#;
    let said = r#"
true true pending null null InvalidStateError InvalidStateError
upgradeneeded 0 1 true true versionchange 1 done true a false false
[auto,s] [auto,s] s id false [by] by n false false true true
ConstraintError SyntaxError InvalidAccessError InvalidAccessError NotFoundError ConstraintError InvalidAccessError NotFoundError InvalidStateError
made true
success false false Event null
1 [auto,s] true s 2
InvalidStateError NotFoundError InvalidAccessError TypeError TypeError
readonly [auto,s] true NotFoundError ReadOnlyError InvalidStateError
complete InvalidStateError InvalidStateError -
InvalidStateError
1 TypeError TypeError TypeError
up 1 5 [auto,s]
5 [s] []
VersionError
[success,5,null,-,IDBVersionChangeEvent]
new 0 0
1
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn records_are_put_and_found() {
    let js = r#"
end((async () => {
  const db = await open('b', 1, d => { d.createObjectStore('out'); d.createObjectStore('in', { keyPath: 'a.b' });
    d.createObjectStore('auto', { autoIncrement: true }); d.createObjectStore('both', { keyPath: 'x.id', autoIncrement: true }) });
  let t = db.transaction(['out', 'in', 'auto', 'both'], 'readwrite');
  const o = t.objectStore('out'), i = t.objectStore('in'), a = t.objectStore('auto'), b = t.objectStore('both');
  say(attempt(() => o.put(1)), attempt(() => o.put(1, {})), attempt(() => o.put(1, NaN)), attempt(() => i.put({ a: { b: 1 } }, 1)),
    attempt(() => i.put({ a: 1 })), attempt(() => i.put(5)), attempt(() => i.put({ a: { b: true } })), attempt(() => o.put(() => 1, 1)),
    attempt(() => b.put(5)), attempt(() => b.put({ x: 5 })), attempt(() => o.get()), attempt(() => o.get(null)), attempt(() => o.delete()),
    attempt(() => o.put(1, [1, [2, null]])));
  say(await ask(o.put({ deep: [1, new Date(5), new Map([[1, 2]]), new Uint8Array([1, 2]), undefined, null, 5n] }, 'k')));
  const v = await ask(o.get('k'));
  say(v, v !== await ask(o.get('k')));
  say(await no(o.add(2, 'k')), await ask(o.add(2, 'l')), await ask(o.get('none')), await ask(o.getKey('l')), await ask(o.getKey('m')));
  say(await ask(i.put({ a: { b: 'q', c: 1 }, z: 1 })), await ask(i.get('q')));
  say(await ask(a.put('one')), await ask(a.put('two')), await ask(a.put('ten', 10)), await ask(a.put('next')), await ask(a.put('text', 'zz')),
    await ask(a.put('low', 3)), await ask(a.put('n2')), await ask(a.put('frac', 20.7)), await ask(a.put('n3')));
  const mine = { y: 1 };
  say(await ask(b.put(mine)), mine, await ask(b.get(1)), await ask(b.put({ x: { id: 7, w: 1 } })), await ask(b.put({ x: { w: 2 } })), await ask(b.getAll()));
  say(await ask(a.getAll()), await ask(a.getAllKeys()), await ask(a.count()), await ask(a.count(IDBKeyRange.bound(2, 11))), await ask(a.getAll(null, 2)),
    await ask(a.getAllKeys(IDBKeyRange.lowerBound(3, true), 2)));
  say(await ask(a.delete(IDBKeyRange.bound(2, 11))), await ask(a.getAllKeys()), await ask(a.delete('never')), await ask(o.clear()), await ask(o.count()));
  say(await done(t));
  t = db.transaction('auto'); say(await ask(t.objectStore('auto').getAllKeys()));
  const r = t.objectStore('auto').get(1); say(r.source === t.objectStore('auto'), r.transaction === t, r.readyState, attempt(() => r.result)); await ask(r); say(r.readyState, r.result, r.error);
})());
"#;
    let said = r#"
DataError DataError DataError DataError DataError DataError DataError DataCloneError DataError DataError TypeError DataError TypeError DataError
k
{deep:[1,D5,M[[1,2]],V1.2,-,null,5]} true
ConstraintError l - l -
q {a:{b:q,c:1},z:1}
1 2 10 11 zz 3 12 20.7 21
1 {y:1} {y:1,x:{id:1}} 7 8 [{y:1,x:{id:1}},{x:{id:7,w:1}},{x:{w:2,id:8}}]
[one,two,low,ten,next,n2,frac,n3,text] [1,2,3,10,11,12,20.7,21,zz] 9 4 [one,two] [10,11]
- [1,12,20.7,21,zz] - - 0
complete
[1,12,20.7,21,zz]
true true pending InvalidStateError
done one null
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn keys_have_an_order_and_ranges() {
    let js = r#"
end((async () => {
  const db = await open('c', 1, d => d.createObjectStore('s'));
  const keys = [3, -1, 0, -0, 1e300, -1e300, Infinity, -Infinity, 0.5, 5e-324, 'a', '', 'aa', 'b', '\u0000', '\ud83d\ude00', '\uffff', 'a\u0000', 'é',
    new Date(0), new Date(-5), new Date(1e12), [], [1], [1, 'a'], ['a'], [[]], [[1], 2], [new Date(3)], new Uint8Array([0]), new Uint8Array([1, 2]), new Uint8Array([255]), new Uint8Array([1]).buffer,
    [new Uint8Array([1]), 1], [1, 'a', 3], ['a\u0000'], ['a', 1]];
  const s = () => db.transaction('s', 'readwrite').objectStore('s');
  for (let i = 0; i < keys.length; i++) await ask(s().put(i, keys[i]));
  const all = await ask(s().getAllKeys());
  say(all.length, all.map(k => typeof k === 'string' ? JSON.stringify(k) : k));
  say(await ask(s().getAll()));
  let bad = 0;
  for (const a of all) for (const b of all) { const c = indexedDB.cmp(a, b), i = all.indexOf(a), j = all.indexOf(b); if (c !== Math.sign(i - j)) bad++ }
  say(bad, indexedDB.cmp(1, 'a'), indexedDB.cmp('b', 'a'), indexedDB.cmp([1, 2], [1, 2]), attempt(() => indexedDB.cmp(1, {})), attempt(() => indexedDB.cmp(1)));
  const loop = []; loop.push(loop);
  const holes = [1, , 2];
  say([null, undefined, true, {}, loop, holes, new Date(NaN), /a/, 5n, [NaN], Object(5)].map(k => attempt(() => indexedDB.cmp(k, 1))));
  const R = IDBKeyRange, r = R.bound(1, 5, true, false);
  say(r.lower, r.upper, r.lowerOpen, r.upperOpen, r.includes(1), r.includes(5), r.includes(3), attempt(() => r.includes({})), r instanceof IDBKeyRange);
  const f = R.lowerBound('a'), g = R.upperBound([1], true), h = R.only(4);
  say(f.lower, f.upper, f.lowerOpen, f.upperOpen, g.lower, g.upper, g.lowerOpen, g.upperOpen, h.lower, h.upper, h.lowerOpen, h.upperOpen);
  say(attempt(() => R.bound(5, 1)), attempt(() => R.bound(1, 1, true)), attempt(() => R.bound(1, 1)), attempt(() => R.only()), attempt(() => R.only({})), attempt(() => new IDBKeyRange()));
})());
"#;
    let said = r#"
36 [-Inf,-1e+300,-1,0,5e-324,0.5,3,1e+300,Inf,D-5,D0,D1000000000000,"","\u0000","a","a\u0000","aa","b","é","😀","￿",B0,B1,B1.2,B255,[],[1],[1,a],[1,a,3],[D3],[a],[a,1],[a ],[B1,1],[[]],[[1],2]]
[7,5,1,3,9,8,0,4,6,20,19,21,11,14,10,17,12,13,18,15,16,29,32,30,31,22,23,24,34,28,25,36,35,33,26,27]
0 -1 1 0 DataError TypeError
[DataError,DataError,DataError,DataError,DataError,DataError,DataError,DataError,DataError,DataError,DataError]
1 5 true false false true true DataError true
a - false true - [1] true true 4 4 false false
DataError DataError <IDBKeyRange> TypeError DataError TypeError
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn indexes_find_records_by_what_is_in_them() {
    let js = r#"
end((async () => {
  const db = await open('d', 1, d => { const s = d.createObjectStore('s', { keyPath: 'id' });
    s.createIndex('n', 'n'); s.createIndex('u', 'u', { unique: true }); s.createIndex('tags', 'tags', { multiEntry: true });
    s.createIndex('two', ['n', 'id']); s.createIndex('len', 'name.length'); s.createIndex('plain', 'tags') });
  const t = db.transaction('s', 'readwrite'), s = t.objectStore('s');
  for (const v of [{ id: 1, n: 5, u: 'a', tags: ['x', 'y', 'x', {}], name: 'abc' }, { id: 2, n: 3, u: 'b', tags: 'y', name: 'ab' },
    { id: 3, n: 5, tags: [], name: '' }, { id: 4, tags: [null, 'z', 1] }, { id: 5, n: {}, u: null, tags: ['x'] }]) await ask(s.put(v));
  const ids = l => l.map(v => v.id);
  for (const n of ['n', 'u', 'tags', 'two', 'len', 'plain']) say(n, ids(await ask(s.index(n).getAll())), await ask(s.index(n).getAllKeys()), await ask(s.index(n).count()));
  const n = s.index('n');
  say(ids([await ask(n.get(5))]), await ask(n.getKey(5)), await ask(n.get(9)), await ask(n.count(5)), ids(await ask(n.getAll(5))), await ask(n.getAllKeys(IDBKeyRange.upperBound(5, true))));
  say(s.index('two').keyPath, s.index('tags').multiEntry, s.index('u').unique, [...s.indexNames], attempt(() => s.index('zz')), s.index('n') === n, n.objectStore === s);
  say(await no(s.put({ id: 9, u: 'a' })), await ask(s.put({ id: 1, u: 'a', n: 7 })), await ask(n.getAllKeys()), await ask(s.index('tags').getAllKeys()));
  say(await ask(s.delete(2)), await ask(s.index('u').getAllKeys()), await ask(s.put({ id: 10, u: 'b' })));
  say(await done(t));
  db.close();
  let why;
  const later = await open('d', 2, (d, t) => { const s = t.objectStore('s'); s.createIndex('late', 'n'); s.deleteIndex('n') });
  const l = later.transaction('s').objectStore('s');
  say([...l.indexNames], await ask(l.index('late').getAllKeys()));
  later.close();
  const bad = await new Promise(y => { const r = indexedDB.open('d', 3); r.onupgradeneeded = () => { const s = r.transaction.objectStore('s'); s.put({ id: 20, same: 1 }); s.put({ id: 21, same: 1 });
     s.createIndex('same', 'same', { unique: true }); r.transaction.onabort = () => say('abort', r.transaction && r.transaction.error, r.result && r.result.version) };
     r.onsuccess = () => y('fine'); r.onerror = () => y([r.error, r.readyState]) });
  say(bad);
  const back = await open('d'); say(back.version, await ask(back.transaction('s').objectStore('s').count()), [...back.transaction('s').objectStore('s').indexNames]);
})());
"#;
    let said = r#"
n [2,1,3] [2,1,3] 3
u [1,2] [1,2] 2
tags [4,1,5,1,2,4] [4,1,5,1,2,4] 6
two [2,1,3] [2,1,3] 3
len [3,2,1] [3,2,1] 3
plain [2,3,5] [2,3,5] 3
[1] 1 - 2 [1,3] [2]
[n,id] true true [len,n,plain,tags,two,u] NotFoundError true true
ConstraintError 1 [2,3,1] [4,5,2,4]
- [1] 10
complete
[late,len,plain,tags,two,u] [3,1]
abort ConstraintError 2
[AbortError,done]
2 5 [late,len,plain,tags,two,u]
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn a_cursor_goes_through_records() {
    let js = r#"
end((async () => {
  const db = await open('e', 1, d => { const s = d.createObjectStore('s'); s.createIndex('g', 'g'); d.createObjectStore('k', { keyPath: 'k' }) });
  const t = db.transaction(['s', 'k'], 'readwrite'), s = t.objectStore('s');
  for (let i = 1; i <= 9; i++) await ask(s.put({ g: i % 3, i }, i));
  const go = (c, all) => { all.push([c.key, c.primaryKey]); c.continue() };
  say(await each(s.openCursor(), go)); say(await each(s.openCursor(null, 'prev'), go));
  say(await each(s.openKeyCursor(IDBKeyRange.bound(3, 6, true)), go));
  const g = s.index('g');
  for (const way of ['next', 'nextunique', 'prev', 'prevunique']) say(way, await each(g.openCursor(null, way), (c, all) => { all.push([c.key, c.primaryKey, c.value.i, c.direction]); c.continue() }));
  say(await each(s.openCursor(), (c, all) => { all.push(c.key); c.advance(4) }));
  say(await each(s.openCursor(), (c, all) => { all.push(c.key); c.continue(c.key + 2.5) }));
  say(await each(g.openKeyCursor(), (c, all) => { all.push([c.key, c.primaryKey]); if (c.key === 0) c.continuePrimaryKey(1, 4); else c.continue() }));
  say(await each(s.openCursor(), (c, all) => { if (all.length) return c.continue(100);
    all.push(attempt(() => c.advance(0)), attempt(() => c.continue(1)), attempt(() => c.continue(0)), attempt(() => c.continue({})), attempt(() => c.continuePrimaryKey(2, 2)),
      c instanceof IDBCursorWithValue, c.source === s, c.request.result === c, c.value === c.value, c.request.source === s);
    c.continue(); all.push(attempt(() => c.continue()), attempt(() => c.delete())) }));
  say(await each(g.openKeyCursor(), (c, all) => { all.push('value' in c, attempt(() => c.update(1)), attempt(() => c.delete()), c.source === g); c.continue(9) }));
  say(await each(s.openCursor(), (c, all) => { if (c.key % 2) all.push(c.delete().source === c); else { const v = c.value; v.i *= 10; const r = c.update(v); all.push(r.readyState) } c.continue() }));
  say(await ask(s.getAll()), await ask(g.getAllKeys()));
  const k = t.objectStore('k'); await ask(k.put({ k: 1, a: 1 }));
  say(await each(k.openCursor(), (c, all) => { all.push(attempt(() => c.update({ k: 2 })), attempt(() => c.update({}))); c.update({ k: 1, a: 2 }); c.continue() }), await ask(k.getAll()));
  let c0; const back = s.openCursor(null, 'prev'); say(await each(back, (c, all) => { c0 = c; all.push(c.key); if (c.key > 4) c.continue(5); else c.continue() }));
  say(await done(t), attempt(() => c0.continue()), attempt(() => c0.value), c0.key, back.result);
})());
"#;
    let said = r#"
[[1,1],[2,2],[3,3],[4,4],[5,5],[6,6],[7,7],[8,8],[9,9]]
[[9,9],[8,8],[7,7],[6,6],[5,5],[4,4],[3,3],[2,2],[1,1]]
[[4,4],[5,5],[6,6]]
next [[0,3,3,next],[0,6,6,next],[0,9,9,next],[1,1,1,next],[1,4,4,next],[1,7,7,next],[2,2,2,next],[2,5,5,next],[2,8,8,next]]
nextunique [[0,3,3,nextunique],[1,1,1,nextunique],[2,2,2,nextunique]]
prev [[2,8,8,prev],[2,5,5,prev],[2,2,2,prev],[1,7,7,prev],[1,4,4,prev],[1,1,1,prev],[0,9,9,prev],[0,6,6,prev],[0,3,3,prev]]
prevunique [[2,2,2,prevunique],[1,1,1,prevunique],[0,3,3,prevunique]]
[1,5,9]
[1,4,7]
[[0,3],[1,4],[1,7],[2,2],[2,5],[2,8]]
[TypeError,DataError,DataError,DataError,InvalidAccessError,true,true,true,true,true,InvalidStateError,InvalidStateError]
[false,InvalidStateError,InvalidStateError,true]
[true,pending,true,pending,true,pending,true,pending,true]
[{g:2,i:20},{g:1,i:40},{g:0,i:60},{g:2,i:80}] [6,4,2,8]
[DataError,DataError] [{k:1,a:2}]
[8,4,2]
complete TransactionInactiveError - - null
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn transactions_wait_for_one_another_and_can_be_given_up() {
    let js = r#"
end((async () => {
  const db = await open('f', 1, d => { d.createObjectStore('a'); d.createObjectStore('b') });
  const all = [];
  const run = (n, stores, mode, f) => { const t = db.transaction(stores, mode); all.push(done(t).then(r => say(n, r))); f(t); return t };
  run('w1', 'a', 'readwrite', t => { const s = t.objectStore('a'); s.put(1, 'k'); s.put(2, 'k').onsuccess = () => s.put(3, 'k') });
  run('r1', 'a', 'readonly', t => t.objectStore('a').get('k').onsuccess = e => say('r1 sees', e.target.result));
  run('wb', 'b', 'readwrite', t => t.objectStore('b').put(1, 'k').onsuccess = () => say('wb put'));
  run('w2', ['a', 'b'], 'readwrite', t => t.objectStore('a').get('k').onsuccess = e => { say('w2 sees', e.target.result); t.objectStore('a').put(9, 'k') });
  run('r2', 'a', 'readonly', t => t.objectStore('a').get('k').onsuccess = e => say('r2 sees', e.target.result));
  await Promise.all(all);
  // Giving up.
  let t = db.transaction('a', 'readwrite'), s = t.objectStore('a');
  s.put('lost', 'k'); s.put('lost', 'new'); s.clear(); const late = s.get('k'); late.onerror = e => say('late', late.error, e.type, e.bubbles, e.cancelable, e.target === late);
  t.addEventListener('error', e => say('at t', e.target === late));
  db.onabort = e => say('db hears', e.type, e.target === t, e.bubbles, e.cancelable); t.abort(); say(attempt(() => s.put(1, 1)), attempt(() => t.abort()));
  say(await done(t)); db.onabort = null;
  say(await ask(db.transaction('a').objectStore('a').get('k')), await ask(db.transaction('a').objectStore('a').getAllKeys()));
  // An error nobody sees to.
  t = db.transaction('a', 'readwrite'); s = t.objectStore('a'); s.put(5, 'z'); s.add(1, 'k');
  db.onerror = e => say('error', e.target.error, e.currentTarget === db, e.eventPhase); say(await done(t), t.error); db.onerror = null;
  say(await ask(db.transaction('a').objectStore('a').getAllKeys()));
  // One that is seen to.
  t = db.transaction('a', 'readwrite'); s = t.objectStore('a'); s.put(5, 'z'); s.add(1, 'k').onerror = e => e.preventDefault(); say(await done(t), t.error);
  say(await ask(db.transaction('a').objectStore('a').getAllKeys()));
  // commit()
  t = db.transaction('a', 'readwrite'); s = t.objectStore('a'); s.put(6, 'y'); t.commit(); say(attempt(() => s.put(1, 1)), attempt(() => t.commit()), await done(t));
  // It goes on for as long as something is asked, and not over a wait for something else.
  t = db.transaction('a'); s = t.objectStore('a'); await ask(s.get('k')); await null; await ask(s.get('k')); await new Promise(y => setTimeout(y, 5)); say(attempt(() => s.get('k')));
  // What is stored is what it was.
  t = db.transaction('a', 'readwrite'); const v = { n: 1 }; t.objectStore('a').put(v, 'v'); v.n = 2; say(await ask(t.objectStore('a').get('v')));
})());
"#;
    let said = r#"
wb put
wb complete
w1 complete
r1 sees 3
r1 complete
w2 sees 3
w2 complete
r2 sees 9
r2 complete
TransactionInactiveError InvalidStateError
at t false
at t false
at t false
late AbortError error true true true
at t true
abort null
9 [k]
error ConstraintError true 3
abort ConstraintError ConstraintError
[k]
complete null
[k,z]
TransactionInactiveError InvalidStateError complete
TransactionInactiveError
{n:1}
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn a_database_changes_when_nobody_has_it_open() {
    let js = r#"
end((async () => {
  const one = await open('g', 1, d => d.createObjectStore('s').put('v', 'k'));
  one.onversionchange = e => { say('one', e.oldVersion, e.newVersion, e.target === one); setTimeout(() => one.close(), 5) };
  const r = indexedDB.open('g', 2); r.onblocked = e => say('blocked', e.oldVersion, e.newVersion);
  r.onupgradeneeded = e => say('up', e.oldVersion);
  const two = await new Promise(y => r.onsuccess = () => y(r.result));
  two.onversionchange = e => { say('two', e.oldVersion, e.newVersion); two.close() };
  const d = indexedDB.deleteDatabase('g'); d.onblocked = () => say('never blocked'); say(await ask(d));
  // Closed while being made.
  const c = indexedDB.open('g', 3); c.onupgradeneeded = () => { c.result.createObjectStore('x'); c.result.close() };
  say(await no(c));
  const left = await open('g'); say(left.version, [...left.objectStoreNames]); left.close();
  // Given up while being made: as it was.
  const g = indexedDB.open('g', 9); g.onupgradeneeded = () => { g.result.createObjectStore('y'); g.transaction.objectStore('x').put(1, 1); g.transaction.abort(); say(attempt(() => g.result.createObjectStore('w'))) };
  say(await no(g)); const same = await open('g'); say(same.version, [...same.objectStoreNames], await ask(same.transaction('x').objectStore('x').count())); same.close();
  const n = indexedDB.open('fresh', 1); n.onupgradeneeded = () => n.transaction.abort(); say(await no(n)); say((await open('fresh', undefined, (d, t, e) => say('fresh', e.oldVersion))).version);
  // Many at once.
  const many = await Promise.all([open('m', 1, d => say('m made')), open('m', 1, d => say('never')), open('m')]); say(many.map(d => d.version), many[0] !== many[1]);
})());
"#;
    let said = r#"
one 1 2 true
blocked 1 2
up 1
two 2 null
-
AbortError
3 [x]
TransactionInactiveError
AbortError
3 [x] 0
AbortError
fresh 0
1
m made
[1,1,1] true
END"#;
    assert_eq!(Window::default().run(js), said.trim_start());
}

#[test]
fn the_pages_of_a_site_see_what_one_does() {
    let window = Window::default();
    let (mut a, mut b) = (window.page(), window.page());
    let open = "var db; open('x', 1, d => d.createObjectStore('s', { autoIncrement: true }))\
        .then(d => db = d);\
        var has = () => ask(db.transaction('s').objectStore('s').getAll()).then(v => say(v));\
        var put = (v, k) => db.transaction('s', 'readwrite').objectStore('s').put(v, k);";
    a.run(open);
    window.settle(&mut [&mut a, &mut b]);
    a.run("put('one')");
    window.settle(&mut [&mut a, &mut b]);
    b.run(open);
    window.settle(&mut [&mut a, &mut b]);
    b.run("has(); put('two')");
    window.settle(&mut [&mut a, &mut b]);
    a.run("has(); put('three')");
    window.settle(&mut [&mut a, &mut b]);
    // Both at once: the one that the window hears last is what there is.
    a.run("put('of a', 1); put('a', 'a')");
    b.run("put('of b', 1); put('b', 'b'); db.transaction('s', 'readwrite').objectStore('s').delete(2)");
    window.settle(&mut [&mut a, &mut b]);
    a.run("has()");
    b.run("has()");
    window.settle(&mut [&mut a, &mut b]);
    assert_eq!(
        a.run("log.join()"),
        "[one,two],[of b,three,a,b]",
        "keys go on from those of the other"
    );
    assert_eq!(b.run("log.join()"), "[one],[of b,three,a,b]");
    // One page changes how it is made, and the other has it no more.
    b.run(
        "log = []; db.onversionchange = e => say('told', e.oldVersion, e.newVersion);\
         var t = db.transaction('s', 'readwrite'); t.onabort = () => say('over', t.error);",
    );
    a.run("db.close(); open('x', 2, d => d.createObjectStore('new')).then(d => db = d)");
    window.settle(&mut [&mut a]);
    window.settle(&mut [&mut a, &mut b]);
    let js = "ask(indexedDB.deleteDatabase('x')).then(() => say('gone')); db.close()";
    a.run(js);
    window.settle(&mut [&mut a, &mut b]);
    assert_eq!(a.run("log.slice(2).join()"), "gone");
    b.run("open('x').then(d => say(d.version, d.objectStoreNames.length))");
    window.settle(&mut [&mut b]);
    assert_eq!(b.run("log.at(-1)"), "1 0");
}

#[test]
fn another_page_that_changes_a_database_closes_it_here() {
    let window = Window::default();
    let (mut a, mut b) = (window.page(), window.page());
    let open = "var db; open('x', 1, d => d.createObjectStore('s')).then(d => db = d);";
    a.run(open);
    window.settle(&mut [&mut a, &mut b]);
    b.run(open);
    window.settle(&mut [&mut a, &mut b]);
    b.run("db.onversionchange = e => say('told', e.oldVersion, e.newVersion)");
    a.run("db.close(); open('x', 2, d => d.createObjectStore('new')).then(d => db = d)");
    window.settle(&mut [&mut a, &mut b]);
    assert_eq!(
        b.run("log.join() + '|' + attempt(() => db.transaction('s'))"),
        "told 1 2|InvalidStateError"
    );
    b.run("open('x').then(d => say(d.version, [...d.objectStoreNames]))");
    window.settle(&mut [&mut a, &mut b]);
    assert_eq!(b.run("log.at(-1)"), "2 [new,s]");
}

#[test]
fn there_is_only_so_much_room() {
    let js = "end((async () => {\
        const db = await open('x', 1, d => d.createObjectStore('s'));\
        const big = 'x'.repeat(2e6), t = db.transaction('s', 'readwrite'), s = t.objectStore('s');\
        say(attempt(() => s.put(big + big, 'too long'))); let n = 0, why;\
        while (!(why = await ask(s.put(big, n)).catch(e => e.name)).length) n++;\
        say(n, why, await ask(s.count())); say(await done(t));\
        say(await ask(db.transaction('s').objectStore('s').count()));\
        say(await new Promise(y => { const r = indexedDB.open('n'.repeat(2000)); r.onerror = () => y(r.error) }));\
        })())";
    assert_eq!(
        Window::default().run(js),
        "DataCloneError\n12 QuotaExceededError 12\ncomplete\n12\nQuotaExceededError\nEND"
    );
}

#[test]
fn a_page_without_storage_has_no_databases() {
    let mut p = Page::new("<p>");
    p.host.take_stores();
    p.run(PRELUDE);
    assert_eq!(p.run("attempt(() => indexedDB.open('x'))"), "SecurityError");
    assert_eq!(
        p.run("attempt(() => indexedDB.deleteDatabase('x'))"),
        "SecurityError"
    );
    assert_eq!(p.run("indexedDB.cmp(1, 2)"), "-1");
}

const PRELUDE: &str = r#"
var log = [];
var show = v => v === undefined ? '-' : v instanceof Date ? 'D' + v.getTime()
  : v instanceof ArrayBuffer ? 'B' + [...new Uint8Array(v)].join('.')
  : ArrayBuffer.isView(v) ? 'V' + [...new Uint8Array(v.buffer)].join('.')
  : Array.isArray(v) ? '[' + v.map(show).join(',') + ']'
  : v instanceof Map ? 'M' + show([...v]) : v === Infinity ? 'Inf' : v === -Infinity ? '-Inf'
  : typeof v === 'object' && v && v.name && v.message !== undefined ? v.name
  : typeof v === 'object' && v && ![Object.prototype, null].includes(Object.getPrototypeOf(v)) ? '<' + v.constructor.name + '>'
  : typeof v === 'object' && v ? '{' + Object.keys(v).map(k => k + ':' + show(v[k])).join(',') + '}'
  : typeof v === 'string' ? v : Object.is(v, -0) ? '-0' : String(v);
var say = (...a) => log.push(a.map(show).join(' '));
var attempt = f => { try { return show(f()) } catch (e) { return e.name } };
var ask = r => new Promise((y, n) => { r.onsuccess = () => y(r.result);
  r.onerror = e => { e.preventDefault(); e.stopPropagation(); n(r.error) } });
var no = r => ask(r).then(v => 'fine ' + show(v), e => e.name);
var done = t => new Promise(y => { t.addEventListener('complete', () => y('complete'));
  t.addEventListener('abort', () => y('abort ' + (t.error && t.error.name))) });
var open = (name, v, up) => new Promise((y, n) => { const r = indexedDB.open(name, v);
  r.onupgradeneeded = e => up && up(r.result, r.transaction, e);
  r.onsuccess = () => y(r.result); r.onerror = () => n(r.error) });
var each = (r, f) => new Promise((y, n) => { const all = []; r.onerror = () => n(r.error);
  r.onsuccess = () => { const c = r.result; if (!c) return y(all); f(c, all) } });
var end = p => p.then(() => log.push('END'), e => log.push('FAILED ' + show(e) + ' ' + (e && e.message)));
"#;

/// A program that signs a reader in has a key that nobody may see, and keeps it for the next
/// page (ADR 132).
#[test]
fn a_key_is_kept_and_still_not_shown() {
    let window = Window::default();
    let (mut a, mut b) = (window.page(), window.page());
    let first = r#"
const s = crypto.subtle, iv = new Uint8Array(12), t = x => new TextEncoder().encode(x);
end((async () => {
  const aes = await s.generateKey({ name: 'AES-GCM', length: 256 }, false, ['decrypt', 'encrypt']);
  const two = await s.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify']);
  const mac = await s.importKey('raw', t('k'), { name: 'HMAC', hash: 'SHA-1', length: 7 }, true, ['sign']);
  const hidden = await s.encrypt({ name: 'AES-GCM', iv }, aes, t('kept'));
  const db = await open('k', 1, d => d.createObjectStore('s'));
  const t1 = db.transaction('s', 'readwrite');
  t1.objectStore('s').put({ aes, two, mac, hidden, again: aes }, 'all');
  say(await done(t1));
})());"#;
    let second = r#"
const s = crypto.subtle, iv = new Uint8Array(12), t = x => new TextEncoder().encode(x);
const what = k => [k.type, k.extractable, JSON.stringify(k.algorithm), k.usages.join('+')].join(' ');
end((async () => {
  const db = await open('k', 1), v = await ask(db.transaction('s').objectStore('s').get('all'));
  say(new TextDecoder().decode(await s.decrypt({ name: 'AES-GCM', iv }, v.aes, v.hidden)), v.aes === v.again);
  const by = { name: 'ECDSA', hash: 'SHA-256' }, signed = await s.sign(by, v.two.privateKey, t('a'));
  say(await s.verify(by, v.two.publicKey, signed, t('a')), await s.verify(by, v.two.publicKey, signed, t('b')));
  for (const k of [v.aes, v.two.privateKey, v.two.publicKey, v.mac]) say(what(k));
  for (const k of [v.aes, v.two.privateKey]) await s.exportKey('jwk', k).catch(e => say(e.name));
})());"#;
    a.run(first);
    window.settle(&mut [&mut a, &mut b]);
    b.run(second);
    window.settle(&mut [&mut a, &mut b]);
    assert_eq!(a.run("log.join()"), "complete,END");
    let curve = r#"{"name":"ECDSA","namedCurve":"P-256"}"#;
    let says = [
        "kept true",
        "true false",
        r#"secret false {"name":"AES-GCM","length":256} encrypt+decrypt"#,
        &format!("private false {curve} sign"),
        &format!("public true {curve} verify"),
        r#"secret true {"name":"HMAC","hash":{"name":"SHA-1"},"length":7} sign"#,
        "InvalidAccessError",
        "InvalidAccessError",
        "END",
    ];
    assert_eq!(b.run("log.join('\\n')"), says.join("\n"));
}
