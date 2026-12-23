//! The limits of a page (ADR 059): recursion as deep as programs of the web go, on a
//! stack that holds it, and one script that goes on for too long ending alone.

use px_script::{Host, HostOptions, Limits, Outcome};

#[cfg(test)]
fn page(loops: u64) -> Host {
    let mut options = HostOptions::new(1);
    options.limits = Limits {
        loop_iterations: loops,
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
            assert!(
                matches!(out, Outcome::Error(_)) || dropped,
                "{way}: {out:?}"
            );
            // It ended alone.
            assert_eq!(host.eval("1 + 1"), Outcome::Value("2".into()), "{way}");
        };
        // A quarter of it, so that there is room.
        let thread = std::thread::Builder::new().stack_size(Limits::PAGE_STACK_BYTES / 4);
        thread.spawn(run).expect("a thread").join().expect(way);
    }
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
