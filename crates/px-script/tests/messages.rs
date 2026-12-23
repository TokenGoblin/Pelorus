//! Values that are copied, and what goes through a channel.

mod page;

use page::Page;
use px_script::{Ask, Step};

/// Run a script on an empty page, and expect what it comes to.
#[track_caller]
fn check(js: &str, expected: &str) {
    assert_eq!(Page::new("<p id=x>").run(js), expected, "{js}");
}

#[cfg(test)]
fn finish(p: &mut Page) {
    while p.host.step() != Step::Idle {}
}

#[test]
fn a_copy_has_everything_and_shares_nothing() {
    check(
        "let a = {n: 1, l: [1, , 'x'], u: undefined, z: null, b: 5n, f: NaN}; let c = structuredClone(a); a.l[0] = 9; \
         c.l[0] + ' ' + c.l.length + (1 in c.l) + c.l[2] + ('u' in c) + c.z + c.b + c.f + (c.l === a.l)",
        "1 3falsextruenull5NaNfalse",
    );
    check(
        "let a = {k: {}}; a.self = a; a.again = a.k; let c = structuredClone(a); (c.self === c) + ' ' + (c.again === c.k) + (c.k === a.k)",
        "true truefalse",
    );
    check(
        "let c = structuredClone(new Map([[{a: 1}, new Set([1, 'b'])]])); let [k, v] = [...c][0]; k.a + [...v].join('') + (v instanceof Set)",
        "11btrue",
    );
    check(
        "let c = structuredClone([new Date(5), /a.b/gi, new RangeError('far'), Object(3), Object('s')]); \
         c[0].getTime() + c[1].source + c[1].flags + c[2].name + c[2].message + (c[2] instanceof RangeError) + (c[3] + 1) + typeof c[4] + c[4].length",
        "5a.bgiRangeErrorfartrue4object1",
    );
    check(
        "class P { constructor() { this.v = 1 } get w() { return 2 } } let c = structuredClone(new P); c.v + ' ' + c.w + (c instanceof P)",
        "1 undefinedfalse",
    );
    check(
        "let a = {get g() { return 7 }}; Object.defineProperty(a, 'h', {value: 1}); a[Symbol('s')] = 1; let c = structuredClone(a); \
         JSON.stringify(Object.getOwnPropertyDescriptor(c, 'g')) + Object.getOwnPropertySymbols(c).length + ('h' in c)",
        "{\"value\":7,\"writable\":true,\"enumerable\":true,\"configurable\":true}0false",
    );
}

#[test]
fn buffers_are_copied_or_given_away() {
    check(
        "let b = new Uint8Array([1, 2, 3, 4]).buffer; let c = structuredClone({b, v: new Uint8Array(b, 1, 2), d: new DataView(b, 2)}); \
         new Uint8Array(b)[1] = 9; [...c.v].join() + (c.v.buffer === c.b) + c.v.byteOffset + c.d.getUint8(0) + b.byteLength",
        "2,3true134",
    );
    check(
        "let b = new Float64Array([1.5]).buffer; let c = structuredClone(b, {transfer: [b]}); new Float64Array(c)[0] + ' ' + b.byteLength",
        "1.5 0",
    );
    check(
        "let b = new ArrayBuffer(2); structuredClone(b, {transfer: [b]}); try { structuredClone(b) } catch (e) { e.name }",
        "DataCloneError",
    );
    check(
        "let b = new ArrayBuffer(2); try { structuredClone(1, {transfer: [b, b]}) } catch (e) { e.name + b.byteLength }",
        "DataCloneError2",
    );
    check(
        "let f = structuredClone(new File(['abc'], 'n.txt', {type: 'text/plain'})); f.name + f.size + f.type + (f instanceof File)",
        "n.txt3text/plaintrue",
    );
}

#[test]
fn what_cannot_be_copied_is_refused() {
    let no = |what: &str| {
        let js = format!("try {{ structuredClone({what}); 'copied' }} catch (e) {{ e.name }}");
        check(&js, "DataCloneError");
    };
    no("() => 1");
    no("{a: {b: [Symbol()]}}");
    no("x");
    no("window");
    no("new Event('a')");
    no("new WeakMap");
    no("Promise.resolve(1)");
    no("new Proxy({}, {})");
    check(
        "try { structuredClone({get a() { throw 5 }}) } catch (e) { e }",
        "5",
    );
    // However deep it is.
    check(
        "let a = {}; let top = a; for (let i = 0; i < 20000; i++) a = a.a = {}; let c = structuredClone(top), n = 0; while (c = c.a) n++; n",
        "20000",
    );
}

#[test]
fn a_message_is_as_it_was_when_it_was_sent() {
    let mut p = Page::new("");
    p.run("var s = ''; onmessage = e => s += '' + e.data.k + e.ports.length + Object.isFrozen(e.ports) + (e.ports === e.ports); let m = {k: 1}; postMessage(m, '*'); m.k = 2");
    assert_eq!(p.host.take_asks(), [Ask::Message]);
    p.host.message();
    assert_eq!(p.run("s"), "10truetrue");
    assert_eq!(
        p.run("try { postMessage(() => 1) } catch (e) { e.name }"),
        "DataCloneError"
    );
    assert_eq!(p.host.take_asks(), []);
    assert_eq!(
        p.run("let h = {k: 1}; history.pushState(h, ''); h.k = 2; '' + history.state.k + (history.state === history.state)"),
        "1true"
    );
    assert_eq!(
        p.run("try { history.replaceState(x => x, '') } catch (e) { e.name + history.state.k }"),
        "DataCloneError1"
    );
}

#[test]
fn a_channel_brings_what_is_sent_in_order_and_as_tasks() {
    let mut p = Page::new("");
    p.run(
        "var s = []; let c = new MessageChannel(); c.port1.onmessage = e => { s.push(e.data); Promise.resolve().then(() => s.push('m')) }; \
         c.port2.postMessage('a'); c.port2.postMessage('b'); s.push('now')",
    );
    finish(&mut p);
    assert_eq!(p.run("s.join()"), "now,a,m,b,m");
    // Nothing comes before a port is started, and then all of it does.
    p.run("s = []; c.port1.postMessage(1); c.port1.postMessage(2); c.port2.addEventListener('message', e => s.push(e.data + '' + (e.target === c.port2)))");
    finish(&mut p);
    assert_eq!(p.run("s.join()"), "");
    p.run("c.port2.start()");
    finish(&mut p);
    assert_eq!(p.run("s.join()"), "1true,2true");
    p.run("s = []; c.port1.close(); c.port1.postMessage(3); c.port2.postMessage(4)");
    finish(&mut p);
    assert_eq!(p.run("s.join()"), "");
}

#[test]
fn a_port_goes_through_another() {
    let mut p = Page::new("");
    p.run(
        "var s = []; let a = new MessageChannel(), b = new MessageChannel(); \
         a.port1.postMessage('before'); \
         b.port1.onmessage = e => { let q = e.ports[0]; s.push((e.data.p === q) + '' + (q === a.port2)); q.onmessage = e => { s.push(e.data); q.postMessage('back') } }; \
         a.port1.onmessage = e => s.push(e.data); \
         b.port2.postMessage({p: a.port2}, [a.port2]); a.port1.postMessage('after')",
    );
    finish(&mut p);
    assert_eq!(p.run("s.join()"), "truefalse,before,after,back,back");
    assert_eq!(
        p.run("try { b.port2.postMessage(0, [a.port2]) } catch (e) { e.name }"),
        "DataCloneError"
    );
    assert_eq!(
        p.run("try { b.port2.postMessage(0, {transfer: [b.port2]}) } catch (e) { e.name }"),
        "DataCloneError"
    );
    assert_eq!(
        p.run("try { b.port2.postMessage(b.port1) } catch (e) { e.name }"),
        "DataCloneError"
    );
}

/// What schedules work with a channel is not held back like nested timers are.
#[test]
fn a_page_that_sends_to_itself_is_not_held_back() {
    let mut p = Page::new("");
    p.run(
        "var n = 0, late = 0; let c = new MessageChannel(); c.port1.onmessage = () => { if (++n < 500) c.port2.postMessage(0) }; c.port2.postMessage(0); \
         setTimeout(() => late = n, 0)",
    );
    while p.host.step() != Step::Idle {}
    let n = p.run("n");
    assert_eq!(n, "500");
    // The timer had its turn in between.
    let late: u32 = p.run("late").parse().expect("a number");
    assert!(late > 0 && late < 500, "{late}");
}

#[test]
fn work_waits_until_the_page_is_idle() {
    let mut p = Page::new("");
    p.run(
        "var s = []; requestIdleCallback(d => s.push((d.timeRemaining() > 0 && d.timeRemaining() <= 50) + '' + d.didTimeout), {timeout: 100}); \
         cancelIdleCallback(requestIdleCallback(() => s.push('no'))); setTimeout(() => s.push('timer')); s.push('now')",
    );
    for _ in 0..200 {
        p.host.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // Which of the two is first goes by how fast this is.
    assert_eq!(p.run("s.sort().join()"), "now,timer,truefalse");
}

#[test]
fn an_event_has_the_ports_a_script_gives_it() {
    check(
        "let c = new MessageChannel; let e = new MessageEvent('m', {data: 3, ports: [c.port1]}); e.data + ' ' + e.ports.length + (e.ports[0] === c.port1) + (e.ports === e.ports) + new MessageEvent('m').ports.length",
        "3 1truetrue0",
    );
}

#[test]
fn a_page_says_what_it_watches_for() {
    check(
        "let o = new IntersectionObserver(() => 0, {rootMargin: '10px 5%', threshold: [1, 0.5]}); o.rootMargin + '|' + o.scrollMargin + '|' + o.thresholds + '|' + o.root + o.takeRecords().length",
        "10px 5% 10px 5%|0px 0px 0px 0px|0.5,1|null0",
    );
    check(
        "try { new IntersectionObserver(() => 0, {rootMargin: '1em'}) } catch (e) { e.name }",
        "SyntaxError",
    );
    check(
        "try { new IntersectionObserver(() => 0, {threshold: 2}) } catch (e) { e.name }",
        "RangeError",
    );
    check(
        "new IntersectionObserver(() => 0, {root: x}).root === x",
        "true",
    );
    check(
        "try { new ResizeObserver(() => 0).observe(x, {box: 'no'}) } catch (e) { e.name }",
        "TypeError",
    );
}
