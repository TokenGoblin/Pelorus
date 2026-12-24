//! Animations that a script plays: their time, their states, and what a page is told.

mod page;

use page::Page;

#[track_caller]
fn check(js: &str, expected: &str) {
    let mut p = Page::new("<p id=x>");
    assert_eq!(p.run(js), expected, "{js}");
    assert_eq!(p.host.uncaught_errors(), Vec::<String>::new());
}

const LONG: &str =
    "let a = x.animate([{opacity: 0}, {opacity: 1}], {duration: 100000, id: 'fade'}); ";

/// Go on with the pictures for this long.
fn look(p: &mut Page, ms: u64) {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < until {
        while p.host.step() != px_script::Step::Idle {}
        p.host.frame();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn it_plays_from_the_start() {
    check(
        &format!(
            "{LONG} [a.id, a.playState, a.currentTime < 1000, a.effect.target === x, a instanceof Animation, \
             x.getAnimations()[0] === a, document.getAnimations().length, a.timeline === document.timeline, a.replaceState].join()"
        ),
        "fade,running,true,true,true,true,1,true,active",
    );
}

#[test]
fn it_is_paused_and_put_somewhere_else() {
    check(
        &format!(
            "{LONG} a.pause(); let r = [a.playState, a.startTime]; a.currentTime = 25000; \
             r.push(a.currentTime, a.effect.getComputedTiming().progress); a.play(); r.push(a.playState, Math.round(a.currentTime / 1000)); \
             a.reverse(); r.push(a.playbackRate, a.playState); a.cancel(); r.push(a.playState, a.currentTime, x.getAnimations().length); r.join()"
        ),
        "paused,,25000,0.25,running,25,-1,running,idle,,0",
    );
}

#[test]
fn timing_goes_by_its_direction_and_its_iterations() {
    let at = |options: &str, time: &str| {
        format!(
            "let a = x.animate(null, {{duration: 100, {options}}}); a.pause(); a.currentTime = {time}; \
             let t = a.effect.getComputedTiming(); t.progress + ' ' + t.currentIteration + ' ' + t.endTime"
        )
    };
    check(
        &at("iterations: 3, direction: 'alternate'", "125"),
        "0.75 1 300",
    );
    check(
        &at("iterations: 3, direction: 'reverse'", "25"),
        "0.75 0 300",
    );
    check(&at("delay: 50, endDelay: 10", "20"), "null null 160");
    check(&at("delay: 50, fill: 'both'", "20"), "0 0 150");
    check(&at("iterations: 2, fill: 'forwards'", "500"), "1 1 200");
    check(&at("iterations: 1.5, fill: 'both'", "500"), "0.5 1 150");
    check(&at("iterations: Infinity", "1050"), "0.5 10 Infinity");
    check(&at("iterationStart: 0.5", "25"), "0.75 0 100");
}

#[test]
fn keyframes_come_in_two_forms() {
    let of = |frames: &str| {
        format!(
            "new KeyframeEffect(x, {frames}, 1).getKeyframes().map(f => f.computedOffset + ':' + (f.opacity ?? '') + (f.marginLeft ?? '')).join()"
        )
    };
    check(
        &of("[{opacity: 0}, {opacity: 1, offset: 0.4}, {}, {marginLeft: '2px'}]"),
        "0:0,0.4:1,0.7:,1:2px",
    );
    check(
        &of("{opacity: [0, 0.5, 1], marginLeft: ['1px', '3px']}"),
        "0:01px,0.5:0.5,1:13px",
    );
    check(&of("{opacity: 1}"), "1:1");
    check(&of("null"), "");
    for bad in [
        "[{offset: 2}]",
        "[{offset: 0.5}, {offset: 0.1}]",
        "[{easing: 'nonsense'}]",
        "7",
    ] {
        let js =
            format!("try {{ new KeyframeEffect(x, {bad}, 1); 'fine' }} catch (e) {{ e.name }}");
        check(&js, "TypeError");
    }
    check(
        "try { x.animate([], {duration: -1}) } catch (e) { e.name }",
        "TypeError",
    );
    check(
        "try { x.animate([], {duration: 9, iterations: Infinity}).finish() } catch (e) { e.name }",
        "InvalidStateError",
    );
}

#[test]
fn a_page_is_told_when_it_ends() {
    let mut p = Page::new("<p id=x>");
    p.run(
        "var s = [], same; var a = x.animate([{opacity: 0}, {opacity: 1}], 20); a.onfinish = e => s.push(e.type, e.currentTime, a.playState); \
         a.finished.then(b => same = b === a); var c = x.animate({opacity: 0}, 1000); c.oncancel = e => s.push(e.type); \
         c.finished.catch(e => s.push(e.name)); c.cancel()",
    );
    assert!(p.host.wants_frame());
    look(&mut p, 60);
    // On a slow machine it has ended before the first frame, and is said to have before
    // either of the events.
    assert_eq!(p.run("same"), "true");
    assert_eq!(p.run("s.join()"), "AbortError,cancel,finish,20,finished");
    assert_eq!(p.run("x.getAnimations().length"), "0");
    assert!(!p.host.wants_frame());
    // `finish()` settles it at once, and it can be played again.
    let js = "s = []; a.play(); a.finished.then(() => s.push('done')); a.finish(); a.playState";
    assert_eq!(p.run(js), "finished");
    assert_eq!(p.run("s.join()"), "done");
}

#[test]
fn one_that_is_covered_by_another_goes() {
    let mut p = Page::new("<p id=x>");
    p.run(
        "var s = []; var o = {duration: 5, fill: 'forwards'}; var a = x.animate({opacity: [0, 1]}, o); \
         a.onremove = e => s.push(e.type); var b = x.animate({opacity: [1, 0]}, o); var c = x.animate({color: ['red', 'blue']}, o)",
    );
    look(&mut p, 40);
    let js = "[s, a.replaceState, b.replaceState, c.replaceState, x.getAnimations().length].join()";
    assert_eq!(p.run(js), "remove,removed,active,active,2");
}
