//! What scripts ask for and what they are told of it: `fetch`, `XMLHttpRequest`, and the
//! bytes, texts and forms that go with them.

mod page;

use page::Page;
use px_script::{Answer, AnswerKind, Ask, Asked, Redirect, Referrer, Step};
use px_websec::cors::{CredentialsMode, RequestMode};

#[cfg(test)]
impl Page {
    /// Everything that has been asked for since the last time.
    fn asked(&mut self) -> Vec<Asked> {
        let all = self.host.take_asks().into_iter();
        all.filter_map(|a| match a {
            Ask::Fetch(asked) => Some(*asked),
            _ => None,
        })
        .collect()
    }

    fn one(&mut self) -> Asked {
        let mut all = self.asked();
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    /// Run what is due.
    fn settle(&mut self) {
        while self.host.step() == Step::Ran {}
    }

    /// Run a script that writes into `out`, and say what it wrote.
    fn says(&mut self) -> String {
        self.run("var said = out.join(' '); out.length = 0; said")
    }
}

#[cfg(test)]
fn page() -> Page {
    let mut p = Page::new("<p>text");
    p.run("var out = []; var log = x => { out.push(String(x)) }; var bad = e => log(e.name)");
    p
}

#[cfg(test)]
fn answer(body: &str) -> Answer {
    Answer {
        kind: AnswerKind::Basic,
        status: 200,
        status_text: b"OK".to_vec(),
        address: "https://example.com/there".to_owned(),
        redirected: false,
        headers: vec![(
            "Content-Type".to_owned(),
            b"application/json; charset=utf-8".to_vec(),
        )],
        body: body.as_bytes().to_vec(),
        goes_on: false,
    }
}

/// Run a script and expect what it writes into `out`, once everything has been run.
#[track_caller]
#[cfg(test)]
fn writes(js: &str, expected: &str) {
    let mut p = page();
    let done = p.run(js);
    assert!(!done.starts_with("threw"), "{js}: {done}");
    p.settle();
    assert_eq!(p.says(), expected, "{js}");
}

#[test]
fn a_page_fetches_and_reads_the_answer() {
    let mut p = page();
    p.run(
        "fetch('data?x=1#top').then(async r => {
            log(r.status); log(r.ok); log(r.url); log(r.type);
            log(r.headers.get('content-type')); log(r.bodyUsed);
            let v = await r.json();
            log(v.a[1]); log(r.bodyUsed);
            r.text().catch(bad);
         })",
    );
    let asked = p.one();
    assert_eq!(asked.address, "https://example.com/dir/data?x=1");
    assert_eq!((asked.method.as_str(), asked.body.len()), ("GET", 0));
    assert_eq!(asked.mode, RequestMode::Cors);
    assert_eq!(asked.credentials, CredentialsMode::SameOrigin);
    assert_eq!(p.says(), "");
    p.host
        .answered(asked.id, Some(answer("{\"a\":[1,\"\u{e9}\"]}")));
    assert_eq!(
        p.says(),
        "200 true https://example.com/there basic application/json; charset=utf-8 false \u{e9} \
         true TypeError"
    );
    // One that comes twice comes once.
    p.host.answered(asked.id, Some(answer("{}")));
    assert_eq!(p.says(), "");
}

#[test]
fn a_page_says_what_it_sends() {
    let mut p = page();
    p.run(
        "fetch('/save', { method: 'post', body: '{}', credentials: 'include',
            headers: { 'X-Own': ' 1 ', Cookie: 'a=2' }, referrer: '', redirect: 'manual',
            referrerPolicy: 'origin', integrity: 'sha256-x' })",
    );
    let a = p.one();
    assert_eq!((a.method.as_str(), a.body.as_slice()), ("POST", &b"{}"[..]));
    let own = ("X-Own".to_owned(), b"1".to_vec());
    let kind = (
        "Content-Type".to_owned(),
        b"text/plain;charset=UTF-8".to_vec(),
    );
    assert_eq!(a.headers, [own, kind]);
    assert_eq!(a.credentials, CredentialsMode::Include);
    assert_eq!(
        (a.redirect, a.referrer),
        (Redirect::Manual, Referrer::Nobody)
    );
    assert_eq!(a.integrity, "sha256-x");

    p.run("fetch(new Request('/a', { method: 'PUT', body: new URLSearchParams('a=b c') }))");
    let a = p.one();
    assert_eq!(
        (a.method.as_str(), a.body.as_slice()),
        ("PUT", &b"a=b+c"[..])
    );

    p.run("fetch('https://other.example/', { mode: 'no-cors', headers: { 'X-Own': 1 } })");
    let a = p.one();
    assert_eq!((a.mode, a.headers.len()), (RequestMode::NoCors, 0));
    // A referrer of another site is not said.
    p.run("fetch('/', { referrer: 'https://other.example/x' })");
    assert_eq!(p.one().referrer, Referrer::Page);
}

#[test]
fn what_cannot_be_asked_for_is_refused_by_the_promise() {
    let mut p = page();
    for js in [
        "fetch('http://[')",
        "fetch('https://me:secret@example.com/')",
        "fetch('/', { method: 'TRACE' })",
        "fetch('/', { method: 'a b' })",
        "fetch('/', { method: 'GET', body: 'x' })",
        "fetch('/', { mode: 'navigate' })",
        "fetch('/', { mode: 'no-cors', method: 'PUT' })",
        "fetch('/', { headers: { 'a b': 1 } })",
        "fetch('/', { headers: [['a']] })",
        "fetch('/', { cache: 'only-if-cached' })",
        "fetch()",
        "fetch('/', { method: Symbol() })",
    ] {
        assert_eq!(p.run(js), "[object Promise]", "{js}");
        p.run(&format!("{js}.catch(bad)"));
        assert_eq!(p.asked().len(), 0, "{js}");
        assert_eq!(p.says(), "TypeError", "{js}");
    }
    p.run("fetch('/').catch(bad)");
    let id = p.one().id;
    p.host.answered(id, None);
    assert_eq!(p.says(), "TypeError");
}

#[test]
fn a_page_can_change_its_mind() {
    let mut p = page();
    p.run(
        "var c = new AbortController; fetch('/slow', { signal: c.signal }).catch(bad);
         fetch('/other', { signal: c.signal }).catch(e => log(e === 'why'))",
    );
    let asked = p.asked();
    p.run("c.abort()");
    let gone: Vec<Ask> = p.host.take_asks();
    let want: Vec<Ask> = asked.iter().map(|a| Ask::Forget { id: a.id }).collect();
    assert_eq!(gone, want);
    assert_eq!(p.says(), "AbortError false");
    p.host.answered(asked[0].id, Some(answer("{}")));
    assert_eq!(p.says(), "");
    p.run("fetch('/late', { signal: c.signal }).catch(bad)");
    assert_eq!((p.asked().len(), p.says().as_str()), (0, "AbortError"));
}

#[test]
fn an_answer_that_is_not_the_pages_says_nothing() {
    let mut p = page();
    p.run(
        "fetch('https://other.example/', { mode: 'no-cors' }).then(async r => {
            log(r.type); log(r.status); log(r.url + '|'); log([...r.headers].length);
            log((await r.text()).length) })",
    );
    let id = p.one().id;
    let secret = Answer {
        kind: AnswerKind::Opaque,
        ..answer("secret")
    };
    p.host.answered(id, Some(secret));
    assert_eq!(p.says(), "opaque 0 | 0 0");
}

#[test]
fn requests_and_responses_are_made_and_copied() {
    writes(
        "let r = new Request('x', { method: 'post', body: 'b', headers: [['A', '1']] });
         log(r.url); log(r.method); log(r.headers === r.headers); log(r.headers.get('a'));
         log(r.signal instanceof AbortSignal); log(r.destination === '');
         let two = r.clone(); two.headers.set('a', '2');
         log(r.headers.get('A')); log(r.bodyUsed);
         let three = new Request(r); log(r.bodyUsed);
         try { r.clone() } catch (e) { bad(e) }
         Promise.all([two.text(), three.text()]).then(log)",
        "https://example.com/dir/x POST true 1 true true 1 false true TypeError b,b",
    );
    writes(
        "let r = new Response('body', { status: 201, statusText: 'Made', headers: { a: 1 } });
         log(r.status); log(r.statusText); log(r.type); log(r.headers.get('content-type'));
         let j = Response.json({ a: [1] }); log(j.headers.get('content-type'));
         let m = Response.redirect('/to', 303); log(m.status); log(m.headers.get('location'));
         log(Response.error().type);
         for (let f of [() => new Response('', { status: 99 }), () => new Response('x',
              { status: 204 }), () => Response.redirect('/', 200), () => m.headers.set('a', 1),
              () => new Response(null, { statusText: '\\n' })])
            try { f(); log('fine') } catch (e) { bad(e) }
         j.text().then(log)",
        "201 Made default text/plain;charset=UTF-8 application/json 303 https://example.com/to \
         error RangeError TypeError RangeError TypeError TypeError {\"a\":[1]}",
    );
}

#[test]
fn headers_go_in_and_come_out() {
    writes(
        "let h = new Headers({ b: 1, A: '2' }); h.append('b', '3');
         for (let [k, v] of h) log(k + '=' + v);
         log(h.has('B')); h.delete('B'); log(h.get('b')); log([...h.keys()]);
         try { new Headers([['a']]) } catch (e) { bad(e) }
         try { h.get('a b') } catch (e) { bad(e) }",
        "a=2 b=1, 3 true null a TypeError TypeError",
    );
}

#[test]
fn blobs_are_made_cut_and_read() {
    writes(
        "let b = new Blob(['ab', new Uint8Array([99, 100]), new Blob(['e'])], { type: 'Text/X' });
         log(b.size); log(b.type); let s = b.slice(1, -1, 'a/b'); log(s.size); log(s.type);
         let f = new File(['x'], 'n.txt', { lastModified: 5 });
         log(f.name + f.lastModified + (f instanceof Blob)); log(String(f));
         s.text().then(log); s.arrayBuffer().then(a => log(a.byteLength));
         s.bytes().then(a => log(a instanceof Uint8Array && a[0]))",
        "5 text/x 3 a/b n.txt5true [object File] bcd 3 98",
    );
    writes(
        "let r = new FileReader; for (let n of ['loadstart', 'progress', 'load', 'loadend'])
            r.addEventListener(n, e => log(n + r.readyState + e.loaded));
         r.readAsDataURL(new Blob(['hi'], { type: 'a/b' }));
         try { r.readAsText(new Blob) } catch (e) { bad(e) }
         r.onloadend = () => { log(r.result); r.onloadend = null;
            r.readAsArrayBuffer(new Blob(['abc'])); r.onload = () => log(r.result.byteLength) }",
        "InvalidStateError loadstart10 progress12 load22 loadend22 data:a/b;base64,aGk= \
         loadstart10 progress13 load23 3 loadend23",
    );
    writes(
        "let r = new FileReader; r.onload = r.onabort = r.onloadend = e => log(e.type);
         r.readAsText(new Blob(['x'])); r.abort(); log(r.readyState); log(r.result)",
        "abort loadend 2 null",
    );
}

#[test]
fn text_becomes_bytes_and_bytes_text() {
    writes(
        "let e = new TextEncoder, d = new TextDecoder; log(e.encode('\u{e9}')); log(e.encoding);
         log(d.decode(e.encode('\u{20ac}'))); let a = new Uint8Array(4);
         let r = e.encodeInto('a\u{20ac}\u{20ac}', a); log(r.read + '/' + r.written); log(a);
         log(d.decode(new Uint8Array([0xe2, 0x82]), { stream: true }).length);
         log(d.decode(new Uint8Array([0xac]).buffer));
         log(new TextDecoder('latin1').encoding);
         log(new TextDecoder('utf-16le').decode(new DataView(new Uint8Array([1, 65, 0]).buffer, 1)));
         try { new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([255])) }
         catch (e) { bad(e) }
         try { new TextDecoder('nothing') } catch (e) { bad(e) }",
        "195,169 utf-8 \u{20ac} 2/4 97,226,130,172 0 \u{20ac} windows-1252 A TypeError RangeError",
    );
}

#[test]
fn forms_are_filled_read_and_sent() {
    let mut p = Page::new("<form id=f><input name=a value=1><input name=file></form>");
    p.run("var out = []; var log = x => { out.push(String(x)) }");
    p.run(
        "let d = new FormData(document.getElementById('f')); log(d.get('a'));
         log(d.get('file').size); d.append('a', 2); log(d.getAll('a'));
         d.set('a', 3); log([...d.keys()]); d.delete('file');
         let f = new File(['x'], 'n'); d.append('f', f); log(d.get('f') === f);
         d.append('g', new Blob(['y'], { type: 't/x' }), 'other'); log(d.get('g').name);
         log(d.has('h')); fetch('/', { method: 'POST', body: d });
         new Response(d).formData().then(async d => log(await d.get('g').text()))",
    );
    let a = p.one();
    let body = String::from_utf8(a.body).unwrap();
    assert!(
        a.headers[0]
            .1
            .starts_with(b"multipart/form-data; boundary=")
    );
    assert!(
        body.contains("name=\"g\"; filename=\"other\"\r\nContent-Type: t/x\r\n\r\ny\r\n"),
        "{body}"
    );
    assert_eq!(p.says(), "1 0 1,2 a,file true other false y");
    writes(
        "new Response('a=1&b=%20', { headers: { 'content-type':
            'application/x-www-form-urlencoded' } }).formData().then(d => log([...d]));
         new Response('x').formData().catch(bad)",
        "a,1,b,  TypeError",
    );
}

#[test]
fn the_older_way_tells_of_every_step() {
    let mut p = page();
    p.run(
        "var x = new XMLHttpRequest;
         for (let n of ['readystatechange', 'loadstart', 'progress', 'load', 'loadend', 'error',
             'abort', 'timeout']) x.addEventListener(n, () => log(n + x.readyState));
         x.open('post', '/there'); x.setRequestHeader('X-Own', 'a');
         x.setRequestHeader('x-own', 'b'); x.send('body'); log(x.status + x.responseText)",
    );
    let a = p.one();
    assert_eq!(a.headers[0], ("X-Own".to_owned(), b"a, b".to_vec()));
    assert!(!a.watched);
    assert_eq!(p.says(), "readystatechange1 loadstart1 0");
    p.host.answered(a.id, Some(answer("{\"a\":1}")));
    assert_eq!(
        p.says(),
        "readystatechange2 readystatechange3 progress3 readystatechange4 load4 loadend4"
    );
    p.run(
        "log(x.status + x.statusText + x.responseURL); log(x.responseText);
         log(x.getResponseHeader('CONTENT-type')); log(x.getAllResponseHeaders().trim());
         log(x.responseXML)",
    );
    assert_eq!(
        p.says(),
        "200OKhttps://example.com/there {\"a\":1} application/json; charset=utf-8 \
         content-type: application/json; charset=utf-8 null"
    );
    // The same one again, for something else.
    p.run("x.open('GET', '/again'); x.responseType = 'json'; x.send()");
    let a = p.one();
    p.says();
    p.host.answered(a.id, Some(answer("{\"a\":[2]}")));
    p.run(
        "out.length = 0; log(x.response.a); log(x.response === x.response);
           try { x.responseText } catch (e) { bad(e) }",
    );
    assert_eq!(p.says(), "2 true InvalidStateError");
}

#[test]
fn a_feed_is_read_as_xml() {
    let mut p = page();
    let ask = "var x = new XMLHttpRequest; x.open('GET', '/feed'); x.onload = () => \
        log(x.responseXML && x.responseXML.querySelector('price').textContent); x.send()";
    for (text, says) in [
        ("<item><price>9.90</price></item>", "9.90"),
        ("<item>", "null"),
    ] {
        p.run(ask);
        let id = p.one().id;
        let feed = Answer {
            headers: vec![("content-type".into(), "application/rss+xml".into())],
            ..answer(text)
        };
        p.host.answered(id, Some(feed));
        assert_eq!(p.says(), says);
    }
}

#[test]
fn the_older_way_fails_stops_and_runs_out_of_time() {
    let mut p = page();
    let setup = "var x = new XMLHttpRequest; x.timeout = 50;
         for (let n of ['readystatechange', 'load', 'loadend', 'error', 'abort', 'timeout'])
            x['on' + n] = () => log(n + x.readyState);
         x.upload.onloadstart = x.upload.onabort = e => log('up' + e.type);
         x.open('POST', '/'); x.send('b'); out.length = 0";
    p.run(setup);
    let a = p.one();
    assert!(a.watched);
    p.host.answered(a.id, None);
    assert_eq!(p.says(), "readystatechange4 error4 loadend4");
    p.settle();
    assert_eq!(p.says(), "");

    p.run(setup);
    let id = p.one().id;
    p.run("x.abort(); log(x.readyState)");
    assert_eq!(p.host.take_asks(), [Ask::Forget { id }]);
    assert_eq!(p.says(), "readystatechange4 upabort abort4 loadend4 0");

    p.run(setup);
    let id = p.one().id;
    std::thread::sleep(std::time::Duration::from_millis(60));
    p.settle();
    assert_eq!(p.host.take_asks(), [Ask::Forget { id }]);
    assert_eq!(p.says(), "readystatechange4 timeout4 loadend4");
    p.host.answered(id, Some(answer("late")));
    assert_eq!(p.says(), "");

    // Stopped as it comes in, by one who only wanted to know what kind it is.
    p.run(setup);
    p.run(
        "x.onprogress = () => { log('progress' + x.readyState + x.status); x.abort() };\
         x.onload = x.upload.onloadstart = x.upload.onabort = null",
    );
    let id = p.one().id;
    p.host.answered(id, Some(answer("some")));
    assert_eq!(
        p.says(),
        "readystatechange2 readystatechange3 progress3200 readystatechange4 abort4 loadend4"
    );
    p.run("log(x.readyState)");
    assert_eq!(p.says(), "0");

    // One that would have everything wait gets nothing.
    p.run(
        "x = new XMLHttpRequest; x.open('GET', '/', false); try { x.send() } catch (e) { bad(e) }",
    );
    assert_eq!((p.asked().len(), p.says().as_str()), (0, "NetworkError"));
}

#[test]
fn a_request_nobody_holds_still_answers() {
    let mut p = page();
    p.run(
        "(() => { let x = new XMLHttpRequest; x.onload = () => log(x.responseText);
          x.open('GET', '/'); x.send() })();
         for (let i = 0; i < 3000; i++) document.createTextNode('x')",
    );
    let id = p.one().id;
    // Whatever the engine lets go of between tasks.
    for _ in 0..3 {
        p.host.answered(u32::MAX, None);
    }
    p.host.answered(id, Some(answer("here")));
    assert_eq!(p.says(), "here");
}

#[test]
fn random_bytes_come_from_outside() {
    writes(
        "log(crypto.getRandomValues(new Uint8Array(3))); log(crypto.randomUUID());
         log(crypto.getRandomValues(new Uint32Array(1))[0].toString(16));
         try { crypto.getRandomValues(new Float32Array(1)) } catch (e) { bad(e) }
         try { crypto.getRandomValues(new Uint8Array(70000)) } catch (e) { bad(e) }",
        "171,171,171 abababab-abab-4bab-abab-abababababab abababab TypeMismatchError \
         QuotaExceededError",
    );
}

#[test]
fn a_name_is_sent_once_and_only_who_listens_in_time_hears_of_the_way_there() {
    let mut p = page();
    p.run("fetch('/', { headers: [['X-Own', 'a'], ['B', 'b'], ['x-own', 'c']] })");
    let own = ("X-Own".to_owned(), b"a, c".to_vec());
    assert_eq!(p.one().headers, [own, ("B".to_owned(), b"b".to_vec())]);

    let late = |body: &str| {
        format!(
            "var x = new XMLHttpRequest; x.open('POST', '/'); x.send({body});
             x.upload.onprogress = x.upload.onload = e => log('up' + e.type)"
        )
    };
    p.run(&late("'b'"));
    let a = p.one();
    assert!(!a.watched);
    p.host.answered(a.id, Some(answer("a")));
    assert_eq!(p.says(), "");
    // Nothing is on its way, so there is nothing to ask another site about first.
    p.run("x.open('POST', '/'); x.send()");
    assert!(!p.one().watched);
}

#[test]
fn a_form_is_read_as_that_button_sends_it() {
    let mut p = page();
    let end = p.run(
        "document.body.innerHTML = '<form><input name=a value=1><button name=b value=2></button>\
           <input name=c value=3 form=none type=submit></form>';
         const f = document.forms[0], [a, c] = 'ac'.split('').map(n => document.getElementsByName(n)[0]);
         for (const go of [() => new FormData(f, a), () => new FormData(f, c),
             () => new FormData().append('a', 'b', 'c'), () => new FormData().set('a', 'b', 'c')])
           try { go() } catch (e) { bad(e) }
         new FormData().append('a', new Blob, 'c')",
    );
    assert_eq!(end, "undefined");
    assert_eq!(p.says(), "TypeError NotFoundError TypeError TypeError");
}
