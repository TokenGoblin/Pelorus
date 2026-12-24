//! The limits of a page (ADR 059): recursion as deep as programs of the web go, on a
//! stack that holds it, and one script that goes on for too long ending alone.

use px_script::{Host, HostOptions, Limits, Outcome};

/// Less than a page has.
const STACK: usize = Limits::PAGE_STACK_BYTES / 4;

#[cfg(test)]
fn page(loops: u64) -> Host {
    let mut options = HostOptions::new(1);
    options.limits = Limits {
        loop_iterations: loops,
        // Three quarters of what the threads here have.
        native_stack: Some(STACK / 4 * 3),
        ..Limits::of_a_page()
    };
    options.spares = 1;
    Host::with_options(options).expect("a host")
}

/// Every way down through the engine's own functions that a script has, each until it is
/// stopped: none runs out of the stack that a page's thread has.
#[test]
fn script_limits_recursion_of_a_page_fits_its_stack() {
    let ways = [
        "function f(n) { return f(n + 1) } f(0)",
        "function f() { [1].forEach(f) } f()",
        "function f() { [2, 1].sort(f) } f()",
        "function f() { 'a'.replace(/a/, f) } f()",
        "function f() { JSON.stringify({ toJSON: f }) } f()",
        "function f() { JSON.parse('[1]', f) } f()",
        "function f() { return Reflect.apply(f, null, []) } f()",
        "class A { constructor() { Reflect.construct(A, []) } } new A",
        "const o = { get x() { return `${o.x}` } }; o.x",
        "const o = { toString() { return '' + o } }; '' + o",
        "const p = new Proxy({}, { get(t, k, r) { return r[k] } }); p.x",
        "function f() { eval('f()') } f()",
        "function f() { new Function('g', 'g()')(f) } f()",
        "function f() { Array.from({ length: 1 }, f) } f()",
        "function* g() { yield* g() } [...g()]",
    ];
    for way in ways {
        let run = move || {
            let mut host = page(1000);
            let out = host.eval(way);
            // (The engine drops the error in one of them: `'' + o` is then `0`.)
            let dropped = way.contains("toString");
            let told = match &out {
                Outcome::Error(e) => e.contains("call stack"),
                _ => dropped,
            };
            assert!(told, "{way}: {out:?}");
            // It ended alone.
            assert_eq!(host.eval("1 + 1"), Outcome::Value("2".into()), "{way}");
        };
        let thread = std::thread::Builder::new().stack_size(STACK);
        thread.spawn(run).expect("a thread").join().expect(way);
    }
}

#[test]
fn script_limits_a_page_hears_that_it_went_too_deep() {
    let run = || {
        let mut host = page(1000);
        let mut is = |script: &str, want: &str| {
            assert_eq!(host.eval(script), Outcome::Value(want.into()), "{script}");
        };
        // As deep as programs count on, and no deeper.
        is(
            "function down(n) { return n ? down(n - 1) + 1 : 0 } down(9900)",
            "9900",
        );
        is(
            "let deepest = 0;
             const sink = n => { deepest = n; sink(n + 1); };
             let said = '';
             try { sink(1); } catch (e) { said = `${e.name} ${e instanceof RangeError}`; }
             said + ' ' + (deepest > 9000 && deepest < 10001)",
            "RangeError true true",
        );
        // What was half done is put away, and everything after it goes on.
        is(
            "const kept = [];
             const under = (n, a, b) => {
               let own = a + b;
               try { under(n + 1, own, 1); } finally { if (n < 3) kept.push(own); }
             };
             try { under(0, 1, 2); } catch { kept.push('caught'); }
             try { [1].map(function g() { return [1].map(g); }); } catch { kept.push('again'); }
             kept.join() + down(9900)",
            "5,4,3,caught,again9900",
        );
    };
    let thread = std::thread::Builder::new().stack_size(STACK);
    thread.spawn(run).expect("a thread").join().expect("deep");
}

#[test]
fn script_limits_only_so_many_scripts_are_spared() {
    let mut host = page(1000);
    let forever = "for (;;) {}";
    assert!(matches!(host.eval(forever), Outcome::Error(_)));
    assert_eq!(host.eval("'on'"), Outcome::Value("on".into()));
    let _ = host.eval(forever);
    assert!(host.terminated().is_some());
}
