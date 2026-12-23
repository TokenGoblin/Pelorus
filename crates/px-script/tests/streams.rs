//! `ReadableStream`, `WritableStream` and `TransformStream`, against what another engine
//! (Node 22) says of the same scripts.

mod page;

use page::Page;
use px_script::Step;

const HELP: &str = "var said = []; \
    let show = x => typeof x === 'string' ? x : x instanceof Uint8Array ? 'u8[' + Array.from(x) + ']' : \
      JSON.stringify(x, (k, v) => v instanceof Uint8Array ? 'u8[' + Array.from(v) + ']' : v === undefined ? 'undef' : v); \
    var log = (...a) => { said.push(a.map(show).join(' ')) }; \
    var tick = () => new Promise(r => setTimeout(r, 5));";

#[track_caller]
fn check(all: &[(&str, &str)]) {
    for (js, expected) in all {
        let mut p = Page::new("<p id=x>");
        p.run(HELP);
        p.run(&format!(
            "(async () => {{ {js}\n }})().catch(e => said.push('THREW ' + e)); ''"
        ));
        while p.host.step() != Step::Idle {}
        assert_eq!(p.run("said.join(' ; ')"), *expected, "{js}");
    }
}

#[test]
fn a_stream_is_read_split_and_left() {
    check(&[
        (
            r#"let s = new ReadableStream({start(c){c.enqueue('a');c.enqueue('b');c.close()}}); let r = s.getReader(); log(s.locked, await r.read(), await r.read(), await r.read()); await r.closed; log('closed'); r.releaseLock(); log(s.locked)"#,
            r#"true {"value":"a","done":false} {"value":"b","done":false} {"value":"undef","done":true} ; closed ; false"#,
        ),
        (
            r#"let n=0; let s = new ReadableStream({pull(c){n++; if(n>3) c.close(); else c.enqueue(n)}},{highWaterMark:2}); await tick(); log(n); for await (let x of s) log(x); log(n, s.locked)"#,
            r#"2 ; 1 ; 2 ; 3 ; 4 false"#,
        ),
        (
            r#"let s = new ReadableStream({start(c){c.error(new TypeError('no'))}}); let r=s.getReader(); try{await r.read()}catch(e){log(e.name,e.message)} try{await r.closed}catch(e){log(e.name)}"#,
            r#"TypeError no ; TypeError"#,
        ),
        (
            r#"let why; let s = new ReadableStream({cancel(w){why=w; return 5}}); log(await s.cancel('x'), why); log(await s.getReader().read())"#,
            r#""undef" x ; {"value":"undef","done":true}"#,
        ),
        (
            r#"let s = new ReadableStream({start(c){c.enqueue(1);c.enqueue(2);c.close()}}); let [a,b]=s.tee(); let ra=a.getReader(), rb=b.getReader(); log(await ra.read(), await ra.read(), await ra.read(), await rb.read(), await rb.read(), await rb.read(), s.locked)"#,
            r#"{"value":1,"done":false} {"value":2,"done":false} {"value":"undef","done":true} {"value":1,"done":false} {"value":2,"done":false} {"value":"undef","done":true} true"#,
        ),
        (
            r#"let got; let s = new ReadableStream({cancel(w){got=w}}); let [a,b]=s.tee(); let p=a.cancel('one'); await tick(); log(got); let q=b.cancel('two'); await Promise.all([p,q]); log(got.join())"#,
            r#""undef" ; one,two"#,
        ),
        (
            r#"try { new ReadableStream({type:'x'}) } catch(e) { log(e.name) } try { new ReadableStream({}, {highWaterMark:-1}) } catch(e) { log(e.name) } try { new ReadableStream({pull:5}) } catch(e) { log(e.name) } try { new ReadableStream({start(){throw new Error('s')}}) } catch(e) { log(e.message) }"#,
            r#"TypeError ; RangeError ; TypeError ; s"#,
        ),
        (
            r#"let s=new ReadableStream({start(c){ log(c.desiredSize); c.enqueue('ab'); log(c.desiredSize); c.close(); log(c.desiredSize); try{c.enqueue(1)}catch(e){log(e.name)} }},{highWaterMark:5,size(x){return x.length}}); log(await s.getReader().read())"#,
            r#"5 ; 3 ; 3 ; TypeError ; {"value":"ab","done":false}"#,
        ),
        (
            r#"let s=new ReadableStream({start(c){ try { c.enqueue(1) } catch(e){ log(e.name) } }},{size(){return NaN}}); try { await s.getReader().read() } catch(e) { log(e.name) }"#,
            r#"RangeError ; RangeError"#,
        ),
        (
            r#"let r=new ReadableStream().getReader(); let p=r.read(); r.releaseLock(); try{await p}catch(e){log(e.name)} try{await r.closed}catch(e){log(e.name)} try{await r.read()}catch(e){log(e.name)}"#,
            r#"TypeError ; TypeError ; TypeError"#,
        ),
        (
            r#"let s=new ReadableStream({start(c){for(let i=0;i<5;i++)c.enqueue(i)}, cancel(w){log('cancel',w)}}); for await (let x of s) { log(x); if (x==2) break } log(s.locked)"#,
            r#"0 ; 1 ; 2 ; cancel "undef" ; false"#,
        ),
        (
            r#"let s=new ReadableStream({start(c){for(let i=0;i<5;i++)c.enqueue(i)}, cancel(w){log('cancel',w)}}); for await (let x of s.values({preventCancel:true})) { log(x); if (x==2) break } log(await s.getReader().read())"#,
            r#"0 ; 1 ; 2 ; {"value":3,"done":false}"#,
        ),
        (
            r#"let s=ReadableStream.from([1,Promise.resolve(2),3]); for await (let x of s) log(x); async function* g(){ try { yield 'a'; yield 'b' } finally { log('fin') } } let r=ReadableStream.from(g()).getReader(); log(await r.read()); await r.cancel(); log('done')"#,
            r#"1 ; 2 ; 3 ; {"value":"a","done":false} ; fin ; done"#,
        ),
        (
            r#"let s=new ReadableStream({type:'bytes',start(c){c.enqueue(new Uint8Array([1,2]));c.close()}}); log(await s.getReader().read()); let q=new ReadableStream({type:'bytes',start(c){try{c.enqueue('x')}catch(e){log(e.name)}}})"#,
            r#"{"value":"u8[1,2]","done":false} ; TypeError"#,
        ),
        (
            r#"let log2=[]; let s=new ReadableStream({start(c){c.enqueue(1);c.enqueue(2);c.close()}}); let r=s.getReader(); r.closed.then(()=>log2.push('closed')); r.read().then(()=>log2.push('r1')); r.read().then(()=>log2.push('r2')); r.read().then(()=>log2.push('r3')); Promise.resolve().then(()=>log2.push('m')); await tick(); log(log2)"#,
            r#"["r1","closed","r2","r3","m"]"#,
        ),
        (
            r#"let l=[]; let s=new ReadableStream({start(){l.push('start')},pull(c){l.push('pull');c.enqueue(l.length); if(l.length>4)c.close()}},{highWaterMark:0}); await tick(); l.push('-'); let r=s.getReader(); await r.read(); l.push('got'); await r.read(); await tick(); log(l)"#,
            r#"["start","-","pull","got","pull"]"#,
        ),
    ]);
}

#[test]
fn a_stream_is_written_to() {
    check(&[
        (
            r#"let out=[]; let w=new WritableStream({start(c){log(typeof c.error, c.signal.aborted)},write(x){out.push(x)},close(){out.push('end')}}); let k=w.getWriter(); log(k.desiredSize, w.locked); await k.ready; k.write(1); log(k.desiredSize); k.write(2); await k.close(); log(out, await k.closed)"#,
            r#"function false ; 1 true ; 0 ; [1,2,"end"] "undef""#,
        ),
        (
            r#"let w=new WritableStream({write(x){ if(x==2) throw new Error('two') }}); let k=w.getWriter(); await k.write(1); try{await k.write(2)}catch(e){log(e.message)} try{await k.write(3)}catch(e){log(e.message)} try{await k.closed}catch(e){log('c',e.message)} try{await k.ready}catch(e){log('r',e.message)} log(k.desiredSize)"#,
            r#"two ; two ; c two ; r two ; null"#,
        ),
        (
            r#"let ab; let w=new WritableStream({start(c){c.signal.addEventListener('abort',()=>log('sig',c.signal.reason))},abort(r){ab=r},write(){return new Promise(()=>{})}}); let k=w.getWriter(); await k.abort('why'); log(ab); try{await k.closed}catch(e){log(e)} try{await k.write(1)}catch(e){log(e)}"#,
            r#"sig why ; why ; why ; why"#,
        ),
        (
            r#"let w=new WritableStream({},{highWaterMark:1}); let k=w.getWriter(); let p=k.ready; k.write(1); log(p===k.ready, k.desiredSize); await k.ready; log(k.desiredSize); k.releaseLock(); try{await k.closed}catch(e){log(e.name)} try{k.desiredSize}catch(e){log(e.name)} log(w.locked); await w.close(); try{await w.close()}catch(e){log(e.name)}"#,
            r#"false 0 ; 1 ; TypeError ; TypeError ; false ; TypeError"#,
        ),
    ]);
}

#[test]
fn one_stream_goes_into_another() {
    check(&[
        (
            r#"let out=[]; let s=new ReadableStream({start(c){c.enqueue(1);c.enqueue(2);c.close()}}); let w=new WritableStream({write(x){out.push(x)},close(){out.push('c')}}); log(await s.pipeTo(w), out, s.locked, w.locked)"#,
            r#""undef" [1,2,"c"] false false"#,
        ),
        (
            r#"let s=new ReadableStream({start(c){c.enqueue(1)},pull(c){c.error(new Error('bad'))}}); let w=new WritableStream({write(x){log('w',x)},abort(e){log('abort',e.message)}}); try{await s.pipeTo(w)}catch(e){log(e.message)}"#,
            r#"w 1 ; abort bad ; bad"#,
        ),
        (
            r#"let s=new ReadableStream({start(c){c.enqueue(1)},cancel(e){log('cancel',e.message)}}); let w=new WritableStream({write(x){throw new Error('full')}}); try{await s.pipeTo(w)}catch(e){log(e.message)} log(s.locked,w.locked)"#,
            r#"cancel full ; full ; false false"#,
        ),
        (
            r#"let a=new AbortController; let s=new ReadableStream({cancel(e){log('cancel',e)}}); let w=new WritableStream({abort(e){log('abort',e)}}); let p=s.pipeTo(w,{signal:a.signal}); await tick(); a.abort('stop'); try{await p}catch(e){log(e)}"#,
            r#"abort stop ; cancel stop ; stop"#,
        ),
        (
            r#"let out=[]; let s=new ReadableStream({start(c){c.enqueue(1);c.close()}}); let w=new WritableStream({write(x){out.push(x)},close(){out.push('c')}}); await s.pipeTo(w,{preventClose:true}); log(out); let k=w.getWriter(); await k.write(5); log(out)"#,
            r#"[1] ; [1,5]"#,
        ),
    ]);
}

#[test]
fn a_stream_is_changed_on_its_way() {
    check(&[
        (
            r#"let t=new TransformStream({start(c){c.enqueue('s')},transform(x,c){c.enqueue(x*2);c.enqueue(x*3)},flush(c){c.enqueue('f')}}); let s=ReadableStream.from([1,2]).pipeThrough(t); let o=[]; for await(let x of s)o.push(x); log(o)"#,
            r#"["s",2,3,4,6,"f"]"#,
        ),
        (
            r#"let t=new TransformStream(); let k=t.writable.getWriter(); let r=t.readable.getReader(); log(k.desiredSize); let p=k.write('x'); log(await r.read()); await p; k.close(); log(await r.read())"#,
            r#"1 ; {"value":"x","done":false} ; {"value":"undef","done":true}"#,
        ),
        (
            r#"let t=new TransformStream({transform(x,c){ if(x==2) c.terminate(); else c.enqueue(x)}}); let k=t.writable.getWriter(); let r=t.readable.getReader(); k.write(1).catch(()=>{}); k.write(2).catch(e=>log('w',e.name)); k.write(3).catch(e=>log('w3',e.name)); log(await r.read(), await r.read())"#,
            r#"{"value":1,"done":false} {"value":"undef","done":true} ; w3 TypeError"#,
        ),
        (
            r#"let t=new TransformStream({transform(x,c){throw new Error('t')}}); let k=t.writable.getWriter(); let r=t.readable.getReader(); k.write(1).catch(e=>log(e.message)); try{await r.read()}catch(e){log('r',e.message)} try{await k.closed}catch(e){log('c',e.message)}"#,
            r#"r t ; t ; c t"#,
        ),
        (
            r#"let t=new TransformStream({cancel(e){log('cancel',e)}}); await t.readable.cancel('enough'); let k=t.writable.getWriter(); try{await k.closed}catch(e){log(e)}"#,
            r#"cancel enough ; enough"#,
        ),
        (
            r#"let d=new TextDecoderStream(); let k=d.writable.getWriter(); let r=d.readable.getReader(); let b=new TextEncoder().encode('héllo €'); k.write(b.subarray(0,2)); k.write(b.subarray(2,8)); k.write(b.subarray(8)); k.close(); let o=''; for(;;){let x=await r.read(); if(x.done)break; o+=x.value+'|'} log(o, d.encoding, d.fatal, d.ignoreBOM)"#,
            r#"h|éllo |€| utf-8 false false"#,
        ),
        (
            r#"let d=new TextDecoderStream('utf-8',{fatal:true}); let k=d.writable.getWriter(); let r=d.readable.getReader(); k.write(new Uint8Array([255])).catch(e=>log('w',e.name)); try{await r.read()}catch(e){log(e.name)}"#,
            r#"TypeError ; w TypeError"#,
        ),
        (
            r#"let e=new TextEncoderStream(); let k=e.writable.getWriter(); let r=e.readable.getReader(); k.write('a\ud83d'); k.write('\ude00b'); k.write('\ud83d'); k.close(); for(;;){let x=await r.read(); if(x.done)break; log(Array.from(x.value))}"#,
            r#"[97] ; [240,159,152,128,98] ; [239,191,189]"#,
        ),
    ]);
}

#[test]
fn a_body_is_a_stream_too() {
    check(&[
        (
            r#"let r=new Response('hello'); let s=r.body; log(s instanceof ReadableStream, r.body===s, r.bodyUsed); let x=await s.getReader().read(); log(new TextDecoder().decode(x.value), r.bodyUsed); try{await r.text()}catch(e){log(e.name)}"#,
            r#"true true false ; hello true ; TypeError"#,
        ),
        (
            r#"let r=new Response(new ReadableStream({start(c){c.enqueue(new Uint8Array([104,105]));c.enqueue(new Uint8Array([33]));c.close()}}),{headers:{'content-type':'text/x'}}); let c=r.clone(); log(await r.text(), await c.text(), r.bodyUsed); let b=await new Response(new Blob(['abc'],{type:'q/r'}).stream()).arrayBuffer(); log(b.byteLength); log(new Response().body, new Response('').body===null)"#,
            r#"hi! hi! true ; 3 ; null false"#,
        ),
        (
            r#"let r=new Response('x'); await r.text(); log(r.bodyUsed); try { r.clone() } catch(e) { log(e.name) } let q=new Response('{"a":1}'); q.body; log(await q.json(), q.bodyUsed)"#,
            r#"true ; TypeError ; {"a":1} true"#,
        ),
        (
            r#"let s=new CountQueuingStrategy({highWaterMark:3}); log(s.highWaterMark, s.size(), s.size===s.size); let b=new ByteLengthQueuingStrategy({highWaterMark:10}); log(b.size(new Uint8Array(4))); try{new CountQueuingStrategy({})}catch(e){log(e.name)}"#,
            r#"3 1 true ; 4 ; TypeError"#,
        ),
        (
            r#"log([ReadableStream,WritableStream,TransformStream,TextDecoderStream].map(x=>x.name+x.length+Object.prototype.toString.call(x.prototype)).join()); log(ReadableStream.prototype[Symbol.asyncIterator]===ReadableStream.prototype.values, typeof ReadableStream.from)"#,
            r#"ReadableStream0[object ReadableStream],WritableStream0[object WritableStream],TransformStream0[object TransformStream],TextDecoderStream0[object TextDecoderStream] ; true function"#,
        ),
    ]);
}
