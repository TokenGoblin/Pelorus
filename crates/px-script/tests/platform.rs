//! What a page finds on the window besides its document: `performance`, its fonts, and
//! what it asks a browser whether it has.

mod page;

use page::Page;
use px_script::{Fired, Step, Target};

/// Run a script on an empty page, and expect what it comes to.
#[track_caller]
fn check(js: &str, expected: &str) {
    assert_eq!(Page::new("<p id=x>").run(js), expected, "{js}");
}

fn finish(p: &mut Page) {
    while p.host.step() != Step::Idle {}
}

#[test]
fn a_page_hears_of_a_promise_that_nobody_asked_about() {
    let mut p = Page::new("");
    p.run(
        "var log = []; onunhandledrejection = e => { log.push(e.reason, e.promise === late, e.cancelable); \
           if (e.reason === 'late') e.preventDefault(); else e.promise.catch(() => {}) }; \
         onrejectionhandled = e => log.push('handled ' + e.reason); \
         var late = Promise.reject('late'); \
         Promise.reject('seen at once').catch(() => {}); \
         var soon = Promise.reject('seen soon'); queueMicrotask(() => soon.catch(() => {})); \
         (async () => { throw 'lost' })(); \
         setTimeout(() => { log.push('timer'); late.catch(() => {}) }, 50)",
    );
    finish(&mut p);
    assert_eq!(
        p.run("log.join()"),
        "late,true,true,lost,false,true,timer,handled late"
    );
    assert_eq!(p.host.uncaught_errors(), ["Uncaught (in promise) \"lost\""]);
}

#[test]
fn frames_of_one_moment_and_one_that_is_called_off_in_it() {
    let mut p = Page::new("");
    p.run(
        "var log = []; requestAnimationFrame(t => { log.push(t); cancelAnimationFrame(second); requestAnimationFrame(() => log.push('next')) }); \
         var second = requestAnimationFrame(() => log.push('never')); requestAnimationFrame(t => log.push(t))",
    );
    p.host.frame();
    assert_eq!(p.run("log.length + ',' + (log[0] === log[1])"), "2,true");
    p.host.frame();
    assert_eq!(p.run("log[2]"), "next");
}

#[test]
fn a_page_times_itself() {
    check(
        "performance.mark('a', {startTime: 5, detail: {n: 1}}); performance.mark('b', {startTime: 9}); \
         let m = performance.measure('m', 'a', 'b'); [m.duration, m.startTime, m.entryType, m instanceof PerformanceEntry, \
         performance.getEntriesByName('a')[0].detail.n, performance.getEntriesByType('mark').length].join()",
        "4,5,measure,true,1,2",
    );
    check(
        "performance.mark('a', {startTime: 5}); performance.clearMarks('a'); performance.measure('all', {start: 1, duration: 2}); \
         performance.getEntriesByType('mark').length + ' ' + JSON.stringify(performance.getEntriesByType('measure')[0])",
        r#"0 {"name":"all","entryType":"measure","startTime":1,"duration":2,"detail":null}"#,
    );
    check(
        "try { performance.measure('m', 'no') } catch (e) { e.name }",
        "SyntaxError",
    );
    check(
        "let t = performance; let was = t.now(); [t instanceof Performance, typeof t.timeOrigin, was <= t.now(), \
         Math.abs(t.timeOrigin + t.now() - Date.now()) < 1000, Math.abs(t.timing.navigationStart - t.timeOrigin) < 2, t.timing.loadEventEnd, \
         t.navigation.type, t.getEntriesByType('resource').length].join()",
        "true,number,true,true,true,0,0,0",
    );
}

#[test]
fn what_is_timed_is_told_later_and_once() {
    let mut p = Page::new("<p id=x>");
    let js = "var said = []; let o = new PerformanceObserver((l, me) => said.push(l.getEntries().map(e => e.name).join('+'), me === o)); \
              performance.mark('before', {startTime: 1}); o.observe({type: 'mark', buffered: true}); performance.mark('after', {startTime: 2}); \
              said.length + PerformanceObserver.supportedEntryTypes.join()";
    assert_eq!(p.run(js), "0mark,measure,navigation");
    finish(&mut p);
    assert_eq!(p.run("said.join()"), "before+after,true");
    assert_eq!(p.run("o.disconnect(); performance.mark('x'); ''"), "");
    finish(&mut p);
    assert_eq!(p.run("said.length"), "2");
    assert_eq!(
        p.run("try { o.observe({}) } catch (e) { e.name }"),
        "TypeError"
    );
}

#[test]
fn a_page_knows_when_it_was_whole() {
    let mut p = Page::new("<p id=x>");
    let js = "var said = ''; document.fonts.ready.then(f => said += (f === document.fonts) + f.status); \
              new PerformanceObserver(l => said += l.getEntries()[0].name).observe({type: 'navigation'}); document.fonts.status";
    assert_eq!(p.run(js), "loading");
    finish(&mut p);
    assert_eq!(p.run("said"), "");
    p.host.read_so_far(true);
    p.host.fire(Target::Window, &Fired::plain("load"));
    finish(&mut p);
    assert_eq!(
        p.run("said"),
        "trueloadedhttps://example.com/dir/page?q=1#top"
    );
    let js = "let t = performance.timing; [t.domComplete >= t.navigationStart, t.loadEventEnd >= t.loadEventStart].join()";
    assert_eq!(p.run(js), "true,true");
}

#[test]
fn script_brings_fonts() {
    check(
        "let f = new FontFace('Big \"One\"', 'url(a.woff2)', {weight: '700'}); let was = f.status; document.fonts.add(f); \
         [was, f.weight, f.display, document.fonts.size, document.fonts.has(f), document.fonts.delete(f), document.fonts.delete(f)].join()",
        "unloaded,700,auto,1,true,true,false",
    );
    let mut p = Page::new("<p id=x>");
    p.run("var said = ''; let f = new FontFace('Own', 'url(a.woff2)'); document.fonts.add(f); f.load().then(g => said += (f === g) + f.status); \
           document.fonts.load('12px Own').then(all => said += all.length); document.fonts.load('12px Other').then(all => said += all.length); \
           document.fonts.forEach((a, b, set) => said += `${a === b}${set.size}`)");
    finish(&mut p);
    assert_eq!(p.run("said"), "true1trueloaded10");
}

#[test]
fn a_page_asks_what_there_is() {
    check(
        "[CSS.supports('--own', 'x'), CSS.supports('(display: grid)'), CSS.supports('(display: nothing)')].join()",
        "true,true,false",
    );
    check(
        "[document.queryCommandSupported('copy'), document.execCommand('copy'), navigator.maxTouchPoints, navigator.webdriver, \
         visualViewport.width === innerWidth, visualViewport.scale, visualViewport instanceof EventTarget].join()",
        "false,false,0,false,true,1,true",
    );
    check(
        "history.scrollRestoration = 'manual'; let was = history.scrollRestoration; history.scrollRestoration = 'no'; was + history.scrollRestoration",
        "manualmanual",
    );
    check(
        "/^\\d\\d\\/\\d\\d\\/\\d{4} \\d\\d:\\d\\d:\\d\\d$/.test(document.lastModified)",
        "true",
    );
}

#[test]
fn a_signal_follows_others() {
    check(
        "let a = new AbortController, b = new AbortController; let s = AbortSignal.any([a.signal, b.signal]); let said = ''; \
         s.onabort = () => said += s.reason; b.abort('b'); a.abort('a'); said + s.aborted + AbortSignal.any([a.signal]).reason",
        "btruea",
    );
}

#[test]
fn elements_say_how_they_are_asked_for() {
    check(
        "let i = new Image; let l = document.createElement('link'); let s = document.createElement('script'); i.crossOrigin = 'x'; \
         i.fetchPriority = 'HIGH'; l.as = 'Script'; s.referrerPolicy = 'no-referrer'; \
         [i.crossOrigin, i.fetchPriority, i.decoding, l.as, l.crossOrigin, s.referrerPolicy, s.getAttribute('referrerpolicy')].join()",
        "anonymous,high,auto,script,,no-referrer,no-referrer",
    );
}

#[test]
fn a_page_checks_what_is_filled_in() {
    let mut p = Page::new("<form id=f><input id=i list=d><datalist id=d></datalist></form>");
    let js = "var said = ''; i.oninvalid = e => said += 'i' + e.cancelable; let was = f.checkValidity() + ' ' + i.validity.valid; \
              i.setCustomValidity('No.'); [was, f.checkValidity(), i.reportValidity(), i.validity.customError, i.validationMessage, \
              i.willValidate, i.list.id, said].join()";
    assert_eq!(
        p.run(js),
        "true true,false,false,true,No.,true,d,itrueitrue"
    );
    assert_eq!(p.run("i.setCustomValidity(''); f.checkValidity()"), "true");
    // Before it is in the page.
    let js = "let n = document.createElement('input'); n.required = true; let r = [n.checkValidity(), n.validity.valueMissing]; \
              n.value = 'x'; r.push(n.checkValidity()); r.join()";
    assert_eq!(p.run(js), "false,true,true");
}

#[test]
fn text_is_put_in_the_place_of_other_text() {
    check(
        "let a = document.createElement('textarea'); x.append(a); a.value = 'one two'; a.setRangeText('1', 0, 3); let r = a.value; \
         a.setRangeText('three', 2, 5, 'select'); r + '|' + a.value + '|' + a.selectionStart + a.selectionEnd",
        "1 two|1 three|27",
    );
}

#[test]
fn a_page_writes_to_the_console_and_nobody_minds() {
    let mut p = Page::new("<p id=x>");
    let js = "let {log, error} = console; log('a', 1, null, [1], {b: 2}, () => 1); error(new TypeError('no')); \
              console.assert(true, 'x'); console.assert(false, 'y'); console.group(); console.time(); console.table([{a: 1}]); \
              console.count('c'); console.dir(document); typeof console.groupEnd()";
    assert_eq!(p.run(js), "undefined");
    let said = p.host.console();
    assert_eq!(said[0], "log: a 1 null […] {…} function");
    assert!(said[1].starts_with("error: TypeError: no"), "{}", said[1]);
    assert_eq!(said[2..], ["assert: y", "group:"]);
    p.run("for (let i = 0; i < 300; i++) console.log('x'.repeat(5000)); ''");
    let said = p.host.console();
    assert_eq!((said.len(), said[0].len()), (100, 500));
}

#[test]
fn a_page_is_told_no_and_the_same_as_everybody() {
    let mut p = Page::new("<button id=b>x</button>");
    p.run(
        "var log = []; \
         for (const n of ['geolocation', 'notifications', 'camera', 'clipboard-write']) \
           navigator.permissions.query({name: n}).then(s => log.push(s.name + s.state + (s instanceof PermissionStatus) + s.onchange)); \
         navigator.permissions.query({name: 'shoes'}).catch(e => log.push(e.name)); \
         navigator.permissions.query().catch(e => log.push(e.name)); \
         navigator.storage.persist().then(v => log.push(v)); \
         navigator.storage.estimate().then(v => log.push(v.usage, v.quota)); \
         b.requestFullscreen().catch(e => log.push(e.name)); \
         document.exitFullscreen().catch(e => log.push(e.name)); \
         screen.orientation.lock('any').catch(e => log.push(e.name))",
    );
    finish(&mut p);
    assert_eq!(
        p.run("log.sort().join()"),
        "0,1073741824,NotSupportedError,TypeError,TypeError,TypeError,TypeError,\
         cameradeniedtruenull,clipboard-writedeniedtruenull,false,geolocationdeniedtruenull,\
         notificationsdeniedtruenull"
            .replace(' ', "")
    );
    check(
        "[screen.orientation.type, screen.orientation.angle, screen.orientation === screen.orientation, \
         screen.orientation instanceof EventTarget, navigator.userActivation.hasBeenActive, \
         navigator.storage === navigator.storage, new DragEvent('drop', {dataTransfer: new DataTransfer}).dataTransfer.types.length].join()",
        "landscape-primary,0,true,true,false,true,0",
    );
}

/// Shops ask to send news before they look whether that is there.
#[test]
fn a_page_may_put_nothing_on_the_screen_and_nobody_is_asked() {
    let mut p = Page::new("");
    p.run(
        "var log = [Notification.permission, 'Notification' in window, Notification.maxActions]; \
         Notification.requestPermission(v => log.push('told ' + v)).then(v => log.push(v)); \
         const n = new Notification('News', {body: 'much', tag: 1, icon: 'a.png'}); \
         log.push(n.title, n.body, n.tag, n instanceof EventTarget); \
         n.onshow = () => log.push('shown'); n.onerror = e => log.push(e.type, e.target === n); n.close(); \
         try { Notification('x') } catch (e) { log.push(e.name) }",
    );
    finish(&mut p);
    assert_eq!(
        p.run("log.join()"),
        "denied,true,0,News,much,1,true,TypeError,denied,told denied,error,true"
    );
}

/// "Shops near me" asks for this, and shows a field for a town when it hears no.
#[test]
fn no_site_is_told_where_the_reader_is_and_nobody_is_asked() {
    let mut p = Page::new("");
    p.run(
        "var log = []; const g = navigator.geolocation, no = e => log.push(e.code, \
             e.code === e.PERMISSION_DENIED, e instanceof GeolocationPositionError, !!e.message); \
         g.getCurrentPosition(() => log.push('found'), no, {timeout: 5}); \
         const id = g.watchPosition(() => log.push('found'), no); g.clearWatch(id); \
         g.getCurrentPosition(() => log.push('found')); \
         try { g.getCurrentPosition() } catch (e) { log.push(e.name) } \
         log.push('at first')",
    );
    finish(&mut p);
    assert_eq!(
        p.run("log.join()"),
        "TypeError,at first,1,true,true,true,1,true,true,true"
    );
}

#[test]
fn a_page_puts_off_work() {
    let mut p = Page::new("");
    p.run(
        "var log = []; let c = new AbortController, late = new AbortController; \
         scheduler.postTask(() => { log.push('a'); return 1 }).then(v => log.push(v)); \
         scheduler.postTask(async () => 2, {delay: 400, priority: 'background'}).then(v => log.push(v)); \
         scheduler.postTask(() => { throw 3 }).catch(e => log.push(e)); \
         c.abort('no'); \
         scheduler.postTask(() => log.push('never'), {signal: c.signal}).catch(e => log.push(e)); \
         scheduler.postTask(() => log.push('never'), {delay: 200, signal: late.signal}).catch(e => log.push(e.name)); \
         late.abort(); \
         (async () => { log.push('b'); await scheduler.yield(); log.push('c') })(); \
         scheduler.postTask(5).catch(e => log.push(e.name))",
    );
    finish(&mut p);
    assert_eq!(p.run("log.join()"), "b,TypeError,a,1,3,no,c,AbortError,2");
}

#[test]
fn a_page_says_something_to_the_reader_and_gets_an_answer() {
    let mut p = Page::new("<p id=x>");
    let js = "JSON.stringify([alert(), alert(5), confirm(), confirm('Yes?'), confirm('No?'), \
              prompt('Yes?', 'a'), prompt('Yes?'), prompt('No?', 'a')])";
    assert_eq!(p.run(js), r#"[null,null,false,true,false,"a!","!",null]"#);
    let said = [
        "Nothing: ",
        "Nothing: 5",
        "Word: ",
        "Word: Yes?",
        "Word: No?",
        "Text: Yes?",
        "Text: Yes?",
        "Text: No?",
    ];
    assert_eq!(*p.drawn.borrow(), said);
}

#[test]
fn small_things_that_libraries_look_for() {
    let mut p = Page::new("<p id=x>one</p><p id=y>two</p>");
    let js = "const r = DOMRect.fromRect({x: 1, width: 5}), f = DOMRectReadOnly.fromRect(); \
              const m = DOMMatrix.fromFloat32Array(new Float32Array([1, 2, 3, 4, 5, 6])); \
              let bad = ''; try { DOMMatrix.fromFloat64Array('x') } catch (e) { bad = e.name } \
              [r instanceof DOMRect, r.right, r.height, f instanceof DOMRect, f.width, m.f, \
               m instanceof DOMMatrix, bad].join()";
    assert_eq!(p.run(js), "true,6,0,false,0,6,true,TypeError");
    let js = "const s = new StaticRange({startContainer: x, startOffset: 9, \
                endContainer: y.firstChild, endOffset: 2}); \
              x.append('more'); \
              [s instanceof AbstractRange, s instanceof Range, s.startContainer.id, s.startOffset, \
               s.endContainer.data, s.endOffset, s.collapsed].join()";
    assert_eq!(p.run(js), "true,false,x,9,two,2,false");
    let js = "class Bad extends Error { constructor(m) { super(m); this.name = 'Bad'; \
                Error.captureStackTrace(this, Bad) } } \
              function here() { return new Bad('no').stack } \
              const o = {}; Error.captureStackTrace(o); const s2 = here(); \
              let why = ''; try { Error.captureStackTrace(1) } catch (e) { why = e.name } \
              [s2.split('\\n')[0], s2.includes('here'), o.stack.startsWith('Error\\n'), \
               Object.keys(o).length, why].join()";
    assert_eq!(p.run(js), "Bad: no,true,true,0,TypeError");
}

/// What goes over pairs asks for one at a time: what is taken away on the way does not come.
/// Programs that bring their own `URL` where this one does otherwise look for it.
#[test]
fn pairs_are_gone_over_as_they_are() {
    check(
        "const p = new URLSearchParams('a=1&b=2&c=3'); let r = ''; \
         p.forEach((v, k) => { p.delete('b'); r += k + v }); \
         const q = new URLSearchParams('a=1&b=2&c=3'); for (const k of q.keys()) q.delete(k); \
         const it = p.entries(), f = new FormData; f.set('x', 'y'); \
         [r, q, it.next().value, it.toArray().length, it.next().done, it[Symbol.iterator]() === it, \
          [...f.values()], [...new Headers({ b: 1, a: 2 }).keys()].join(''), \
          (() => { try { URLSearchParams.prototype.keys.call({}) } catch (e) { return e.name } })()].join('|')",
        "a1c3|b=2|a,1|1|true|true|y|ab|TypeError",
    );
}

/// Forms that sites make only to ask what a browser can do.
#[test]
fn a_field_in_no_document_answers_for_what_is_in_it() {
    check(
        "const i = document.createElement('input'), r = []; \
         for (const [type, value] of [['email', '1)'], ['email', 'a@b.de'], ['url', ':)'], \
             ['url', 'https://a.de/'], ['text', 'x'], ['range', '1)'], ['range', '7.4'], ['color', 'red']]) { \
             i.type = type; i.value = value; r.push(type + i.checkValidity() + i.value) } \
         i.type = 'number'; i.max = 5; i.value = 7; r.push(i.validity.rangeOverflow); \
         i.type = 'text'; i.pattern = 'a+'; i.value = 'ab'; r.push(i.validity.patternMismatch); \
         r.push(SVGRect === DOMRect, SVGPoint === DOMPoint, document.createEvent('DragEvent') instanceof DragEvent); \
         r.join()",
        "emailfalse1),emailtruea@b.de,urlfalse:),urltruehttps://a.de/,texttruex,rangetrue50,rangetrue7,\
         colortrue#000000,true,true,true,true,true",
    );
}
