//! What the published version of the script engine gets wrong and our copy of it gets right
//! (ADR 070). When all of this passes with the engine as its makers publish it, the copy in
//! `third_party` can go.
//!
//! What is expected here is what the language says, and what another engine answers.

#![allow(clippy::expect_used)]

mod page;

use page::Page;

#[track_caller]
fn check(js: &str, expected: &str) {
    assert_eq!(Page::new("").run(js), expected, "{js}");
}

/// What is on the left has the value that it had.
#[test]
fn an_operand_is_read_before_the_next_one_writes() {
    check("(function(a,b){return a-(a=b)})(5,3)", "2");
    check("(function(a){return a+a++})(5)", "10");
}

/// A place in a program that has read or written a property before looks again when a
/// prototype on the way has changed. A setter that was gone brought the process down.
#[test]
fn what_a_place_remembers_of_a_property_can_change() {
    check(
        "(function(){let p={x:1},o=Object.create(p),g=q=>q.x,r=[];for(let i=0;i<3;i++)r.push(g(o));p.x=2;r.push(g(o));delete p.x;r.push(g(o));return r.join()})()",
        "1,1,1,2,",
    );
    check(
        "(function(){let p={set x(v){this.y=v}},o=Object.create(p),s=(q,v)=>{q.x=v},r=[];s(o,1);s(o,2);r.push(o.y);delete p.x;s(o,3);r.push(o.y,Object.keys(o));return r.join()})()",
        "2,2,y,x",
    );
}

/// Whoever takes a stack apart goes by its first line being what the error says.
#[test]
fn a_stack_says_what_is_wrong_and_then_where() {
    check("new TypeError('no').stack.split('\\n')[0]", "TypeError: no");
    check("new Error().stack.split('\\n')[0]", "Error");
    check(
        "class Odd extends Error { get message() { throw 1 } } Odd.prototype.name = 'Odd'; new Odd().stack.split('\\n')[0]",
        "Odd",
    );
    // One that was not thrown by anything that runs has one too.
    check(
        "try { new Function('(') } catch (e) { typeof e.stack }",
        "string",
    );
    // A name of nothing is where it is written, and not where the function begins.
    check(
        "function f() {\n let a = 1;\n   nothing(a) } try { f() } catch (e) { /:3:4\\)$/.test(e.stack.split('\\n')[1]) }",
        "true",
    );
}

/// Programs that were made small are full of this.
#[test]
fn a_variable_may_have_the_name_of_a_parameter_with_a_default() {
    check(
        "(function(e,t={}){var t=t||1;return typeof t})(1)",
        "object",
    );
    check("(function(a,b=2){var b;return b})(1)", "2");
}

/// What a function in the expression of a `switch` declares is not declared outside of it.
#[test]
fn a_function_in_a_switch_keeps_its_names_to_itself() {
    check(
        "(function(){var d=3;switch((function(){let d;return 1})()){default:return d}})()",
        "3",
    );
    check(
        "(function(){switch({m(){let d}}){default:return typeof d}})()",
        "undefined",
    );
    check(
        "(function(){switch([()=>{let d}]){default:return typeof d}})()",
        "undefined",
    );
    check(
        "(function(){switch(new class{m(){let d}}){default:return typeof d}})()",
        "undefined",
    );
    check(
        "(function(){switch((()=>{let d=5;return 1})()){case 1:{function d(){}};return typeof d}})()",
        "function",
    );
    check(
        "(function(){let r=[];switch(1){case (()=>{let d=5;return 1})():r.push(typeof d);default:r.push(typeof d)}return r.join()})()",
        "undefined,undefined",
    );
}

/// An error that was thrown in a function and caught left things where the value waited.
#[test]
fn what_is_returned_is_not_lost_to_a_finally() {
    check(
        "(function(){try{return 'a'}finally{try{(()=>{throw 1})()}catch(e){}}})()",
        "a",
    );
    check(
        "(function(){try{return true}finally{try{(function(){throw 2})()}catch(e){'ab'.split(/a/)}}})()",
        "true",
    );
    check(
        "(function(){try{return 1}finally{l:{try{return 2}finally{break l}}}})()",
        "1",
    );
    check(
        "(function(){try{throw 1}catch(e){try{return true}finally{Math.abs(1)}}finally{try{(()=>{throw 2})()}catch(e){Math.abs(3)}}})()",
        "true",
    );
    check(
        "[...(function*(){try{yield 1;return 2}finally{yield 3;try{(()=>{throw 1})()}catch(e){yield e}}})()].join()",
        "1,3,1",
    );
}

/// After about 100,000 of them the scripts of a page ended.
#[test]
fn errors_that_are_caught_leave_nothing_behind() {
    check(
        "let n=0;for(let i=0;i<200000;i++){try{Math.max(1,2,3,(()=>{throw 1})())}catch(e){n++}}n",
        "200000",
    );
}

/// `break` to a name around a loop used to end the process, or the loop around that.
#[test]
fn a_loop_that_is_left_from_inside_another_takes_its_place_along() {
    check(
        "(function(){let r=[];for(let a of [1,2,3]){l:{for(let b of [7,8]){break l}}r.push(a)}return r.join()})()",
        "1,2,3",
    );
    check(
        "(function(){let r=[];for(let a of [1,2,3]){l:{try{for(let b of [7,8]){break l}}finally{r.push('f')}}r.push(a)}return r.join()})()",
        "f,1,f,2,f,3",
    );
}

/// As it is in every browser, whatever other blocks declare.
#[test]
fn a_function_in_a_block_is_known_around_it() {
    check(
        "(function(){if(0)function a(){};switch(0){case 1:let a;}return String(a)})()",
        "undefined",
    );
    check(
        "(function(){for(var q of [1]){if(0)function d(){}};{let d;{}}return String(d)})()",
        "undefined",
    );
}

#[test]
fn functions_and_classes_say_what_they_are() {
    check("(function(a=()=>1){return a.name})()", "a");
    check("({m(a=()=>1){return a.name}}).m()", "a");
    check("String(class A{b(){}})", "class A{b(){}}");
    check(
        "String(new (class B extends Array{constructor(){super()}})().constructor)",
        "class B extends Array{constructor(){super()}}",
    );
    check("String(class{static x=1})", "class{static x=1}");
}

/// Putting something after the last element of an array is quick, and is still a write to an
/// element that is not there.
#[test]
fn an_array_grows_as_a_write_has_it() {
    check(
        "(function(){let a=[],r=[];r.push(a.push(1),a.push(2.5),a.push('x'),a.push());a[4]=1;a[5]=2;r.push(a.length,a.join('-'));return r.join()})()",
        "1,2,3,3,6,1-2.5-x--1-2",
    );
    // Somebody gave a prototype an element.
    check(
        "(function(){let r='';Object.defineProperty(Array.prototype,'0',{set(v){r+='set'+v+','},configurable:true});let a=[];a[0]=5;r+=a.length+',';let n=a.push(6);r+=n+',';delete Array.prototype[0];return r+(0 in a)})()",
        "set5,0,set6,1,false",
    );
    check(
        "(function(){let r='';Object.defineProperty(Object.prototype,'1',{value:7,configurable:true});let a=[1];a[1]=5;r+=a.length+',';try{a.push(6)}catch(e){r+=e.name}delete Object.prototype[1];return r})()",
        "1,TypeError",
    );
    // One that may not grow, or whose length stays.
    check(
        "(function(){let r=[],a=[1];Object.preventExtensions(a);a[1]=2;r.push(a.length);try{a.push(6)}catch(e){r.push(e.name)}let b=[1];Object.defineProperty(b,'length',{writable:false});b[1]=2;r.push(b.length);try{b.push(6)}catch(e){r.push(e.name)}return r.join()})()",
        "1,TypeError,1,TypeError",
    );
    // Others than the plain ones.
    check(
        "(function(){class A extends Array{};let a=new A;a.push(1);a[1]=2;let r=[a.length,a instanceof A];let o={length:2};[].push.call(o,'x');r.push(o[2],o.length);let s=[];s.length=3;s.push(1);r.push(s.length,0 in s);let p=[];Object.setPrototypeOf(p,null);p[0]=1;r.push(p.length);let w=Reflect.set([],0,1,o);r.push(w,o[0]);return r.join()})()",
        "2,true,x,3,4,false,1,true,1",
    );
}

/// What an object has is read all at once where nobody can tell the difference.
#[test]
fn keys_come_as_if_each_had_been_asked_for() {
    // Those above come later, once, and not when something below hides them.
    check(
        "(function(){let up={a:1,b:2,c:3},o=Object.create(up,{b:{value:1},d:{value:1,enumerable:true}});o.e=1;o[2]=1;o[1]=1;o[Symbol()]=1;let r=[];for(let k in o)r.push(k,typeof k);return r.join()})()",
        "1,string,2,string,d,string,e,string,a,string,c,string",
    );
    // One that is gone when it is its turn does not come, and one that came does not again.
    check(
        "(function(){let up={a:1,b:1},o=Object.create(up),r=[];o.a=1;o.x=1;o.y=1;o.z=1;for(let k in o){r.push(k);if(k=='a'){delete o.x;delete o.a}if(k=='y')o.new=1}return r.join()})()",
        "a,y,z,b",
    );
    check(
        "(function(){let r=[];for(let k in new Proxy({a:1,b:2},{ownKeys(t){r.push('keys');return Reflect.ownKeys(t)},getOwnPropertyDescriptor(t,k){r.push('?'+k);return Reflect.getOwnPropertyDescriptor(t,k)}}))r.push(k);for(let k in 'ab')r.push(k);for(let k in [5,,6])r.push(k);for(let k in null);for(let k in undefined);return r.join()})()",
        "keys,?a,a,?b,b,0,1,0,2",
    );
    check(
        "(function(){let r=[];outer:for(let k in {a:1,b:1}){for(let j in {c:1,d:1}){r.push(k+j);if(j=='c')continue outer}}function*g(o){for(let k in o)yield k}r.push(...g({x:1,y:2}));return r.join()})()",
        "ac,bc,x,y",
    );
    check(
        "(function(){let o={b:1,a:2};o[3]=1;Object.defineProperty(o,'h',{value:1});return JSON.stringify([Object.keys(o),Object.values(o),Object.entries(o),Object.keys('ab'),Object.values([7,8]),Object.entries([9])])})()",
        r#"[["3","b","a"],[1,1,2],[["3",1],["b",1],["a",2]],["0","1"],[7,8],[["0",9]]]"#,
    );
    check(
        "(function(){let r=[],o={get a(){delete o.b;return 1},b:2,c:3};return JSON.stringify([Object.values(o),Object.entries({get x(){return 5}})])})()",
        r#"[[1,3],[["x",5]]]"#,
    );
}

#[test]
fn objects_are_copied_as_if_each_property_had_been() {
    check(
        "(function(){let s=Symbol(),a={x:1,[s]:2,3:4},b={...a,x:5,...null,...'hi'},c={...b};a.x=9;c.y=1;return JSON.stringify([b,c,b[s],c[s],a])})()",
        r#"[{"0":"h","1":"i","3":4,"x":5},{"0":"h","1":"i","3":4,"x":5,"y":1},2,2,{"3":4,"x":9}]"#,
    );
    // The copy is one of its own.
    check(
        "(function(){let a={x:1,y:2},b={...a},c=Object.assign({},a);b.x=5;c.z=1;delete c.y;return JSON.stringify([a,b,c])})()",
        r#"[{"x":1,"y":2},{"x":5,"y":2},{"x":1,"z":1}]"#,
    );
    check(
        "(function(){let r=[],a={get g(){r.push('get');return 1}},b={...a};let f=Object.freeze({q:1}),h={...f},p={__proto__:{up:1},own:1},k={...p};h.q=2;let {own,...rest}={own:1,z:2,w:3};return JSON.stringify([r,Object.getOwnPropertyDescriptor(b,'g'),h,k,k.up===undefined,rest])})()",
        r#"[["get"],{"value":1,"writable":true,"enumerable":true,"configurable":true},{"q":2},{"own":1},true,{"z":2,"w":3}]"#,
    );
    // A write asks whoever has a word in it.
    check(
        "(function(){let r=[],up={set s(v){r.push('set'+v)}},t=Object.create(up);Object.assign(t,{a:1,s:2,b:3});r.push(Object.keys(t).join('-'));let src={a:1,s:2,b:3},up2={set s(v){delete src.b}},t2=Object.create(up2);Object.assign(t2,src);r.push(Object.keys(t2).join('-'));return r.join()})()",
        "set2,a-b,a",
    );
    check(
        "(function(){let r=[];for(let t of [Object.freeze({}),Object.create({get a(){return 1}}),Object.defineProperty({},'a',{value:1})])try{Object.assign(t,{a:2});r.push('no')}catch(e){r.push(e.name)}let a=Object.assign([],['x','y']);r.push(a.length,Object.assign(new String('q'),{z:1}).z,Object.assign(function(){},{n:1}).n);return r.join()})()",
        "TypeError,TypeError,TypeError,2,1,1",
    );
    check(
        "(function(){let l=[],p=new Proxy({},{set(t,k,v){l.push(k+v);return Reflect.set(t,k,v)}});Object.assign(p,{a:1,b:2});Object.assign({},new Proxy({c:3},{get(t,k){l.push('get'+String(k));return t[k]}}));return l.join()})()",
        "a1,b2,getc",
    );
    // What a place in a program remembers of an object is true of its copy.
    check(
        "(function(){let f=o=>o.x,g=o=>{o.y=1;return o},r=[];for(let i=0;i<4;i++){let a={x:i,k:1},b={...a};r.push(f(a),f(b),Object.keys(g(b)).join(''),Object.keys(a).join(''))}return r.join()})()",
        "0,0,xky,xk,1,1,xky,xk,2,2,xky,xk,3,3,xky,xk",
    );
}

/// A pattern is made ready once. What was made of it holds nothing of who used it.
#[test]
fn a_pattern_written_once_is_a_new_one_each_time() {
    check(
        "(function(){let f=()=>/a/g,a=f(),b=f();a.lastIndex=2;a.x=1;return [a===b,b.lastIndex,b.x,f().test('ba'),a.source,b.flags].join()})()",
        "false,0,,true,a,g",
    );
    check(
        "(function(){let r=/a/g;r.exec('aa');r.compile('b','i');let s=/a/g;return [r.lastIndex,r.source,r.flags,r.test('B'),s.source,s.flags,s.test('b'),new RegExp('b').flags,new RegExp('b','i').flags,RegExp(/b/i,'g').flags].join()})()",
        "0,b,i,true,a,g,false,,i,g",
    );
    check(
        "(function(){let r=[];for(let p of['(','(',')'])try{new RegExp(p);r.push('no')}catch(e){r.push(e.name)}for(let i=0;i<1200;i++)new RegExp('x'+i);r.push(new RegExp('x7').test('x7'),new RegExp('x1100').test('x1'));return r.join()})()",
        "SyntaxError,SyntaxError,SyntaxError,true,false",
    );
}

/// Text in ASCII is looked through where it is, any other as a copy with wider letters.
#[test]
fn what_a_pattern_finds_is_the_same_in_every_kind_of_text() {
    for (text, places) in [
        ("xAbab", "1,2,3,4"),
        ("\u{e9}Abab", "1,2,3,4"),
        ("\u{416}Abab", "1,2,3,4"),
    ] {
        check(
            &format!(
                "(function(){{let r=[],p=/[ab]/ig,m;while(m=p.exec('{text}'))r.push(m.index);return r.join()}})()"
            ),
            places,
        );
        check(
            &format!(
                "(function(){{let t='{text}',y=/(?<=A)b/y;y.lastIndex=2;return [y.test(t),y.lastIndex,/^b/.test(t),/^.\\w(b)(?<n>a)?(z)?/d.exec(t).indices.join('|'),/b$/.exec(t).index,t.replace(/B/ig,(m,i)=>i),t.split(/a/i).length,/\\bA/.test(t),/a/g[Symbol.match](t).length].join(';')}})()"
            ),
            match text.chars().next() {
                // A letter of a word only here.
                Some('x') => "true;3;false;0,4|2,3|3,4|;4;xA2a4;3;false;1",
                _ if text.starts_with('\u{e9}') => {
                    "true;3;false;0,4|2,3|3,4|;4;\u{e9}A2a4;3;true;1"
                }
                _ => "true;3;false;0,4|2,3|3,4|;4;\u{416}A2a4;3;true;1",
            },
        );
    }
    check(
        "(function(){let r=/k/iu;return [r.test('K'),r.test('\\u212a'),/\\u212a/i.test('k'),/\\u212a/iu.test('k'),/[^x]/iu.exec('X'),/\\w/iu.test('\\u017f'),/s/iu.test('\\u017f'),/\\u017f/iu.test('s'),/x$/m.exec('ax\\nb').index,/^b/m.exec('ax\\nb').index,/./s.test('\\n'),/a/g.exec('')===null].join()})()",
        "true,true,false,true,,true,true,true,1,3,true,true",
    );
}

/// A variable is looked for where it was when the program was read, unless it may have moved.
#[test]
fn a_variable_is_found_when_others_come_between() {
    check(
        "(function(){let r=[];function f(s,x){eval(s);return (()=>x)()}r.push(f('',1),f('var x=2',1),f('var y=2',1));return r.join()})()",
        "1,2,1",
    );
    check(
        "(function(){let v=1,g=()=>v,r=[];with({v:2}){r.push(v,g(),(()=>v)())}let o={};with(o){r.push(v);o.v=3;r.push(v);delete o.v;r.push(v)}return r.join()})()",
        "2,1,2,1,3,1",
    );
    check(
        "(function(){var z='far';function f(){eval('var z=1');let g=()=>typeof z+z,a=g();eval('delete z');return a+g()}return f()})()",
        "number1stringfar",
    );
    check(
        "(function(){let r=[],f=()=>later;try{f()}catch(e){r.push(e.name)}let later=5;r.push(f());try{(()=>nowhere)()}catch(e){r.push(e.name,e.message)}r.push(typeof nowhere);let h;{h=()=>w;try{h()}catch(e){r.push(e.name)}let w;r.push(h())}return r.join()})()",
        "ReferenceError,5,ReferenceError,nowhere is not defined,undefined,ReferenceError,",
    );
}

/// Arguments lie on the stack of the program, few or many.
#[test]
fn a_built_in_function_gets_all_its_arguments() {
    check(
        "(function(){let r=[];for(let n of[0,1,5,6,7,8,40]){let a=Array.from({length:n},(_, i)=>i);r.push(Math.max(...a),[].concat(...a).length,String.fromCharCode(...a).length,[].push.apply([],a))}return r.join()})()",
        "-Infinity,0,0,0,0,1,1,1,4,5,5,5,5,6,6,6,6,7,7,7,7,8,8,8,39,40,40,40",
    );
}

/// What a program does with a variable of its own is done where that is, without a copy.
#[test]
fn a_variable_that_is_used_in_place_is_the_one_from_then() {
    check(
        "(function(){let r=[],o={n:'o',k:1,f(...a){return this.n+a.map(x=>x.n||x)}},p={n:'p',k:2,f:o.f};let a=o;r.push(a.f(a=p,a,a=3));a=o;r.push(a[(a=p,'k')],a.k);a=o;r.push(a[(a=p,'f')](a));a=o;r.push(a.f?.(a=p),(a=o).f(a));a=[a];r.push(a[0].f(a=1),a);return r.join('|')})()",
        "op,p,3|1|2|op|op|oo|o1|1",
    );
    check(
        "(function(){let r=[];function f(a,b,a){return [a,b,arguments.length]}r.push(f(1,2,3),f(1));function g(a,b){var a,c=()=>a;a=a+1;return [a,c(),arguments[0],b]}r.push(g(1));function h(a,a2=a,{b}=a,...c){a=9;return [a2.b,b,c.length]}r.push(h({b:1},undefined,undefined,4,5));function i(x){function x(){}return typeof x}r.push(i(1));r.push((function(a){'use strict';a=2;return arguments[0]})(1),(x=>{x++;return x})(1));return r.join('|')})()",
        "3,2,3|,,1|2,2,2,|1,1,2|function|1|2",
    );
    check(
        "(function(){let r=[];r.push((()=>{for(let i=0;i<3;i++){let j=i;(()=>j)();if(i==1)return i}})());r.push((()=>{for(const x of [1,2])try{return x}finally{r.push('f')}})());r.push((()=>{let v=1;try{return v}finally{v=2}})());r.push((()=>{switch(1){case 1:{let q=5;return (()=>q)()}}})());class A{constructor(){return}}class B{constructor(){return {z:1}}}class C extends A{constructor(){super();for(let i of [1])return}}r.push(new A instanceof A,new B().z,new C instanceof C);return r.join()})()",
        "1,f,1,1,5,true,1,true",
    );
}

/// Going through an array is as if its iterator had been asked for every element.
#[test]
fn an_array_is_gone_through_as_it_is_then() {
    check(
        "(function(){let r=[],a=[1,2,3];for(let x of a){r.push(x);if(x==1)a.push(4);if(x==2)a.length=3}let [b,,c=7,d=8]=[1,2];r.push(b,c,d);let h=[,1];h[3]=2;for(let x of h)r.push(x);Array.prototype[0]='p';for(let x of [,5])r.push(x);delete Array.prototype[0];return r.join()})()",
        "1,2,3,1,7,8,,1,,2,p,5",
    );
}

/// When a program changed how arrays are gone through, that is how it is done.
#[test]
fn how_an_array_is_gone_through_can_be_changed() {
    check(
        "(function(){let r=[],a=[1,2,3];a[Symbol.iterator]=function*(){yield 9};r.push([...a],(([x])=>x)(a));let p=Array.prototype,v=p[Symbol.iterator];p[Symbol.iterator]=function*(){yield 'z'};let [q]=[1];p[Symbol.iterator]=v;r.push(q);let I=Object.getPrototypeOf([][Symbol.iterator]()),n=I.next;I.next=function(){let o=n.call(this);if(!o.done)o.value+='!';return o};let [s]=['s'];for(let t of ['t'])r.push(t);I.next=n;r.push(s);I.return=function(){r.push('left',typeof this.next);return {}};let [u]=[1,2];for(let w of [1,2])break;let [y,z]=[1];delete I.return;return r.join()})()",
        "9,9,z,t!,s!,left,function,left,function",
    );
}

/// `for`-`in` sees what becomes of the object meanwhile, and what is hidden stays so.
#[test]
fn names_are_those_that_are_there_when_it_is_their_turn() {
    check(
        "(function(){let r=[],o={a:1,b:2,c:3};for(let k in o){r.push(k);delete o.b;o.d=1}let p=Object.create({x:1,a:0,y:2},{h:{value:1},y:{value:1,enumerable:false}});p.a=5;for(let k in p)r.push(k);for(let k in 'ab')r.push(k);for(let k in [7,8])r.push(k);function* g(){for(let k in {i:1,j:2})yield k}r.push(...g());for(let k in {m:1,n:2})for(let l in {o:1}){r.push(k+l);break}try{for(let k in {t:1})throw k}catch(e){r.push(e)}return r.join()})()",
        "a,c,a,x,0,1,0,1,i,j,mo,no,t",
    );
}

/// Objects written the same way share how they were made and nothing else.
#[test]
fn an_object_that_is_written_is_a_new_one() {
    check(
        "(function(){let r=[],m=v=>({x:v,y:v+1,'0':2,x2:3}),a=m(1),b=m(2);Object.freeze(a);b.z=1;let c=m(3);r.push(Object.keys(a),Object.keys(b),Object.keys(c),c.x);let s=()=>({x:1,x:2,get g(){return 5},g2(){return super.toString===Object.prototype.toString}}),d=s();s();r.push(d.x,d.g,s().g2(),JSON.stringify(Object.getOwnPropertyDescriptor(s(),'x')));class K{static f=1;static name='n'}r.push(K.f,K.name);Object.defineProperty(Object.prototype,'w',{set(){r.push('no')},configurable:true});let t=()=>({w:4});t();r.push(t().w);delete Object.prototype.w;return r.join('|')})()",
        r#"0,x,y,x2|0,x,y,x2,z|0,x,y,x2|3|2|5|true|{"value":2,"writable":true,"enumerable":true,"configurable":true}|1|n|4"#,
    );
}

/// What `exec` returns is made when somebody sees it.
#[test]
fn a_pattern_answers_the_same_whoever_asks() {
    check(
        r"(function(){let r=[],x=/(\d)(z)?/g;r.push(x.test('a1b2'),x.lastIndex,x.test('a1b2'),x.lastIndex,x.test('a1b2'),x.lastIndex);let m=/(?<n>b)(c)?/.exec('abd');r.push(Object.keys(m),m.index,m.input,m.groups.n,m[2]);m=/b(c)?/d.exec('abd');r.push(Object.keys(m),m.indices[0],m.groups);m='xay'.match(/a/);r.push(Object.keys(m),JSON.stringify(Object.getOwnPropertyDescriptor(m,'groups')||0));let y=/a/;y.exec=()=>null;r.push(y.test('a'),'a'.replace(y,'b'),'a'.search(y));y.exec=()=>1;try{y.test('a')}catch(e){r.push(e.name)}class R extends RegExp{exec(s){r.push('e'+s);return super.exec(s)}}r.push(new R('q').test('q'),'q1q'.split(new R('1')));let z=/a/y;r.push(z.test('ba'),z.test('ab'),z.lastIndex);return r.join('|')})()",
        r#"true|2|true|4|false|0|0,1,2,index,input,groups|1|abd|b||0,1,index,input,groups,indices|1,2||0,index,input,groups|{"writable":true,"enumerable":true,"configurable":true}|false|a|-1|TypeError|eq|eq1q|eq1q|eq1q|true|q,q|false|true|1"#,
    );
}

/// A list made from another has what each step of it was.
#[test]
fn lists_are_made_from_lists_as_they_are_then() {
    check(
        "(function(){let r=[],a=[1,2,3,4];r.push(a.map((x,i,l)=>{if(i==0)l[1]=9;if(i==1)l.length=3;return x}).length,a);let h=[1,,3];r.push(h.map(x=>x).length,1 in h.map(x=>x),h.filter(()=>1),h.reduce((p,q)=>p+q));class A extends Array{}let s=A.from([1,2]).map(x=>x*2);r.push(s instanceof A,s.length,s);let f=Object.freeze([1,2]);r.push(f.map(x=>x+.5),f.slice(1));try{'use strict';f.push(1)}catch(e){r.push(e.name)}let g=[];Object.defineProperty(g,'0',{get(){return 'g'},enumerable:true});r.push(g.map(x=>x+x),g.concat([1]));let q=new Array(3);r.push(q.map(()=>1).length,q.fill(-0).map(x=>1/x));return r.join('|')})()",
        "4|1,9,3|3|false|1,3|4|true|2|2,4|1.5,2.5|2|TypeError|gg|g,1|3|-Infinity,-Infinity,-Infinity",
    );
}

/// A function is given its `this` as it is written.
#[test]
fn this_is_what_the_kind_of_function_says() {
    check(
        "(function(){let r=[];function s(){return typeof this}function t(){'use strict';return typeof this}function u(){return ()=>typeof this}r.push(s(),s.call(1),s.call('a'),s.call(null),t(),t.call(1),t.call(null),u.call(2)(),u.call({})());let o={f(){return this===o},g(){return (()=>this===o)()}};r.push(o.f(),o.g(),[1].map(function(){return this.k},{k:3})[0]);return r.join()})()",
        "object,object,object,object,undefined,number,object,object,object,true,true,3",
    );
}

/// A place that reads or writes a property knows what it did the last time, and not more.
#[test]
fn a_place_that_knows_a_property_sees_that_it_changed() {
    check(
        "(function(){let r=[],g=o=>o.x,s=(o,v)=>{o.x=v};let a={x:1,y:2},b={x:3,y:4};for(let i=0;i<3;i++){s(a,i);r.push(g(a),g(b))}Object.freeze(a);s(a,9);r.push(g(a));Object.defineProperty(b,'x',{get(){return 'got'},set(v){r.push('set'+v)},configurable:true});s(b,5);r.push(g(b));delete b.x;r.push(g(b));s(b,6);r.push(g(b));class P{get x(){return 'p'}m(){return 1}}let c=new P,m=o=>o.m();r.push(g(c),m(c),m(c));P.prototype.m=()=>2;r.push(m(c));c.m=()=>3;r.push(m(c));let q=[1,2,3];let l=(o,v)=>{o.length=v};l(q,2);l(q,1);r.push(q,q.length);let n=o=>o.length;r.push(n('abc'),n(q),n({length:7}),n(()=>1));let z=new Proxy({},{get:(t,k)=>'z'+String(k)});r.push(g(z),g({}),g(z));Object.prototype.x='far';r.push(g({}));delete Object.prototype.x;r.push(g({}));return r.join()})()",
        "0,3,1,3,2,3,2,set5,got,,6,p,1,1,2,3,1,1,3,1,7,0,zx,,zx,far,",
    );
}

/// What is the same and what an array makes of itself.
#[test]
fn the_same_is_the_same_and_an_array_makes_what_it_is_told() {
    check(
        "(function(){let r=[],s='a',t=s+'b',u='ab',o={},y=Symbol('y');r.push(t===u,s===u,1===1.0,0===-0,NaN===NaN,0.1+0.2===0.3,1.5===1.5,null===undefined,null===null,o===o,o==={},y===y,y===Symbol('y'),true===true,true===false,true===1,10n===10n,10n===11n,1===1n,2**31===2147483648,(-1>>>0)===4294967295,'1'===1);let a=[1,2,3];r.push(typeof t,typeof s,typeof y,typeof 1n);let C=a.constructor;Object.defineProperty(Array,Symbol.species,{get(){return undefined},configurable:true});r.push(a.map(x=>x)instanceof Array);Object.defineProperty(Array,Symbol.species,{value:function(n){this.n=n},configurable:true,writable:true});r.push(a.map(x=>x).n,a.slice(1).n,a.filter(x=>x>1).n);a.constructor=undefined;r.push(a.map(x=>x).length);return r.join()})()",
        "true,false,true,true,false,false,true,false,true,true,false,true,false,true,false,false,true,false,false,true,true,false,string,string,symbol,bigint,true,3,2,0,3",
    );
}

/// A place that writes knows what may not be written, and one that reads knows whose it is.
#[test]
fn a_place_that_knows_a_property_keeps_to_what_may_be_written() {
    check(
        "(function(){let r=[],s=(o,v)=>{o.x=v},g=o=>o.x;let a={x:1,y:2};s(a,2);Object.freeze(a);s(a,3);s(a,4);s(a,5);r.push(g(a));let b={w:0,x:1,y:2,z:3};delete b.y;for(let i=0;i<3;i++){s(b,i);r.push(g(b))}delete b.w;r.push(g(b));s(b,7);r.push(g(b),b.z);Object.defineProperty(b,'x',{writable:false});s(b,8);s(b,9);r.push(g(b));Object.setPrototypeOf(b,{q:1});r.push(g(b));let p={x:'p'},c=Object.create(p);r.push(g(c),g(c));p.x='n';r.push(g(c));c.x='o';r.push(g(c));delete c.x;r.push(g(c));delete p.x;r.push(g(c));let u=new Uint8Array(2);u.x=1;s(u,4);r.push(g(u));let f=function(){};s(f,1);s(f,2);r.push(g(f));return r.join()})()",
        "2,0,1,2,2,7,3,7,7,p,p,n,o,n,,4,2",
    );
}

/// `using` in a function ended the engine, and the page with it. What it names is there now;
/// nothing is given back yet when the function is done.
#[test]
fn using_in_a_function_does_not_end_the_engine() {
    check(
        "(function(){function f(){using a=undefined,b=null;return [a,b]}let g=()=>{using c=null;return ()=>c};let r=[];r.push(...f(),g()());{using d=undefined;r.push(typeof d)}return JSON.stringify(r)})()",
        r#"[null,null,null,"undefined"]"#,
    );
}

/// Ways to write a program that others read and this one did not. Each stood in a file that
/// many sites load, and the whole file was gone.
#[test]
fn programs_are_read_as_others_read_them() {
    // What the lines of a declaration begin with.
    check(
        "(function(){let a = 1\n , b\n , c = 3; const d = 4\n , e = 5; return [a,typeof b,c,d,e].join()})()",
        "1,undefined,3,4,5",
    );
    // A name that is worked out, with what it is when there is none.
    check(
        "(function(){let k='q',f=({[k]:i=7},{['r'+k]:s=8,t:[u]=[9]})=>[i,s,u].join();return f({},{rq:2})+f({q:1},{t:[3]})})()",
        "7,2,91,8,3",
    );
    check(
        "(function(){let k='q',f=({[k]:{a},[k+k]:[b]})=>a+b;return f({q:{a:1},qq:[2]})})()",
        "3",
    );
    // `async` is a name too, and so are `of` and `using`.
    check(
        "(function(){function async(...a){return a.length?x=>a.join('+')+x:'none'}var y=[5,6];return [async(1,(2,3))(4),async(...y)(7),async(),async\n(8)(9),typeof (async(1)),typeof async(a=>a)].join()})()",
        "1+34,5+67,none,89,function,function",
    );
    check(
        "(function(){let f=[async()=>1,async(a,b=2)=>a+b,async a=>a,async({a,b:[c]},[d]=[],...e)=>c,async of=>of,async using=>using,async(a={await:1,b(){var await}}.await,b=function(){var await})=>a];return f.map(g=>g.constructor.name+g.length+(g() instanceof Promise)).join()})()",
        "AsyncFunction0true,AsyncFunction1true,AsyncFunction1true,AsyncFunction1true,AsyncFunction1true,AsyncFunction1true,AsyncFunction0true",
    );
    check(
        "(function(){var using, of, async;\n// one\nusing = 1;\nof = 2; async = 3; return using+of+async})()",
        "6",
    );
    // What stands behind the call of the class above.
    check(
        "(function(){class A{constructor(a){this.a=a}m(n){return this.a+n}}let r=[];class B extends A{constructor(){r.push(super(1).m(2))}}new B;class C extends A{constructor(){super([3]).a.push(4)}}r.push(new C().a);return r.join()})()",
        "3,3,4",
    );
}

/// What may not be written with `async` in front still may not.
#[test]
fn programs_that_are_wrong_are_still_wrong() {
    for wrong in [
        "async(...a, b) => 1",
        "async(a, a) => 1",
        "async(await) => 1",
        "async(a = (b = await) => 1) => 1",
        "async(a = await 1) => 1",
        "async(a) => { let a }",
        "async({a: 1}) => 1",
        "async(a.b) => 1",
        "async (a)\n=> 1",
        "async\n(a) => 1",
        "async(,)",
        "async(a = 1) => { 'use strict' }",
        "let a = 1\n , , b",
        "let a = 1 ,",
        "async({a = 1})",
        "({a = 1})",
        "({eval = 1}) => { 'use strict' }",
    ] {
        let js = format!("try{{(0,eval)({wrong:?});'read'}}catch(e){{e.name}}");
        check(&js, "SyntaxError");
    }
}

/// A function that only gives something is asked each time, and in its own place.
#[test]
fn a_function_that_only_gives_gives_what_is_there() {
    for (js, expected) in [
        (
            "(function(){let x=1,g=()=>x,r=[g()];x=2;r.push(g());return r.join()})()",
            "1,2",
        ),
        (
            "(function(){let g=()=>x,r;try{r=g()}catch(e){r=e.name}let x=3;return r+g()})()",
            "ReferenceError3",
        ),
        (
            "(function(){let o={k:1},g=()=>o.k,r=[g()];o.k=2;r.push(g());o={k:3};r.push(g());o={get k(){return 'get'}};r.push(g());o={};r.push(g());o=Object.create({k:4});r.push(g());return r.join()})()",
            "1,2,3,get,,4",
        ),
        (
            "(function(){let o=null,g=()=>o.k;try{g()}catch(e){return e.name}})()",
            "TypeError",
        ),
        ("(function(){let s='abc',g=()=>s.length;return g()})()", "3"),
        (
            "(function(){var x=1,g;with({x:2}){g=()=>x}return g()})()",
            "2",
        ),
        (
            "(function(){var x=1;function f(){eval('var x=5');return (()=>x)()}return f()+x})()",
            "6",
        ),
        (
            "(function(){let x=1;function F(){return x}let o=new F;return typeof o+F()})()",
            "object1",
        ),
        (
            "(function(){let x={a:1};function F(){return x}return new F().a})()",
            "1",
        ),
        (
            "(function(){let x=7;return [1,2].map(()=>x).join()+Reflect.apply(()=>x,0,[])+(()=>x)(1,2,3)})()",
            "7,777",
        ),
        (
            "(function(){let x=7;return `${{toString:()=>x}}`+ +{valueOf:()=>x}})()",
            "77",
        ),
        (
            "(function(){let x=7;let g=async()=>x;return g() instanceof Promise})()",
            "true",
        ),
        (
            "(function(){let x=7;let g=function*(){return x};return g().next().value})()",
            "7",
        ),
    ] {
        check(js, expected);
    }
}

/// What is called by way of `call` is called as it says.
#[test]
fn a_call_by_way_of_call_is_the_call_it_stands_for() {
    for (js, expected) in [
        (
            "(function(){'use strict';function f(){return typeof this+arguments.length}return [f.call(),f.call(1),f.call(null,1,2)].join()})()",
            "undefined0,number0,object2",
        ),
        ("(function(){return this===globalThis}).call()", "true"),
        ("(function(){return typeof this}).call(1)", "object"),
        ("[].slice.call({0:'a',1:'b',length:2},1).join()", "b"),
        ("(function(a,b){return this.x+a+b}).call({x:1},2,3)", "6"),
        (
            "(function(){let f=function(){return this.x};return f.call.call(f,{x:9})})()",
            "9",
        ),
        (
            "(function(){let c=Function.prototype.call.bind([].slice);return c([1,2,3],1).join()})()",
            "2,3",
        ),
        (
            "(function(){try{Function.prototype.call.call(1)}catch(e){return e.name}})()",
            "TypeError",
        ),
        (
            "(function(){let o={call:Function.prototype.call};try{o.call(1)}catch(e){return e.name}})()",
            "TypeError",
        ),
        (
            "(function(){class A{};try{A.call({})}catch(e){return e.name}})()",
            "TypeError",
        ),
        (
            "(function(){let f=function(){return this.v},p=new Proxy(f,{apply:(t,h,a)=>'p'+a.length});return p.call({v:1},1,2)})()",
            "p2",
        ),
        (
            "(function(){function f(){throw new Error('x')}try{f.call(0)}catch(e){return e.message}})()",
            "x",
        ),
        (
            "(function(){let f=function(n){return n?f.call(this,n-1)+1:0};return f.call(0,100)})()",
            "100",
        ),
        (
            "(function(){let f=function(){return new.target===undefined};return f.call({})})()",
            "true",
        ),
        (
            "(function(){try{new (function(){}).call()}catch(e){return e.name}})()",
            "TypeError",
        ),
    ] {
        check(js, expected);
    }
}

/// A name in brackets is the name.
#[test]
fn a_name_in_brackets_is_the_name() {
    for (js, expected) in [
        (
            "(function(){let o={a:1};o['a']++;o['b']=2;o['c d']=3;return Object.keys(o).join()+o['a']+o.b+o['c d']})()",
            "a,b,c d223",
        ),
        (
            "(function(){let o=[5,6];o['1']=7;o['-1']=8;o['01']=9;return [o['0'],o[1],o['-1'],o['01'],o.length,o['length']].join()})()",
            "5,7,8,9,2,2",
        ),
        (
            "(function(){let o={['']:1,a:{b:2}};return o['']+o?.['a']?.['b']+(delete o['a'])+('a' in o)})()",
            "4",
        ),
        (
            "(function(){let o={__proto__:{x:1}};o['__proto__']={x:2};return o.x})()",
            "2",
        ),
        (
            r#"(function(){let o={'\ud800':1};return o['\ud800']})()"#,
            "1",
        ),
        (
            "(function(){let o={f(){return this.k},k:4};return o['f']()+o['f'].call({k:1})})()",
            "5",
        ),
        (
            "(function(){class A{m(){return 1}}class B extends A{m(){return super['m']()+1}}return new B()['m']()})()",
            "2",
        ),
        (
            "(function(){let {['a']:x}={a:3};return x+'abc'['length']+'abc'['1']})()",
            "6b",
        ),
    ] {
        check(js, expected);
    }
}

/// What a text has is what the prototype of texts has now.
#[test]
fn the_methods_of_a_text_are_those_of_now() {
    for (js, expected) in [
        (
            "(function(){let g=s=>s.tag,r=[];r.push(g('a'));String.prototype.tag=1;r.push(g('a'),g('b'));String.prototype.tag=2;r.push(g('a'));delete String.prototype.tag;r.push(g('a'));Object.prototype.tag=3;r.push(g('a'));delete Object.prototype.tag;r.push(g('a'));return r.join()})()",
            ",1,1,2,,3,",
        ),
        (
            "(function(){Object.defineProperty(String.prototype,'me',{get(){'use strict';return typeof this},configurable:true});let g=s=>s.me,r=[g('a'),g('b'),g(new String('c'))];delete String.prototype.me;return r.join()})()",
            "string,string,object",
        ),
        (
            "(function(){let g=s=>s.at,r=[];for(let v of ['a',[1],'b',String.prototype,'c'])r.push(g(v)===String.prototype.at);return r.join()})()",
            "true,false,true,true,true",
        ),
    ] {
        check(js, expected);
    }
}

/// An environment knows the one that is around it, whatever is around that.
#[test]
fn what_is_around_a_function_stays_around_it() {
    for (js, expected) in [
        (
            "(function(){let r=[];for(let i=0;i<3;i++){let j=i*2;r.push(()=>()=>i+j)}return r.map(f=>f()()).join()})()",
            "0,3,6",
        ),
        (
            "(function(){var r=[];with({a:1}){with({b:2}){r.push((()=>a+b)());let c=3;r.push((()=>a+b+c)())}}return r.join()})()",
            "3,6",
        ),
        (
            "(function(){let f=[];for(let i of [1,2]){try{throw i}catch(e){let k=e+i;f.push(()=>{let z=k;return ()=>z+e})}}return f.map(g=>g()()).join()})()",
            "3,6",
        ),
        (
            "(function(){function f(){eval('var q=1');let g=()=>q;let d=delete q;let t;try{g()}catch(e){t=e.name}return d+t}return f()})()",
            "trueReferenceError",
        ),
        (
            "(function(){function f(){eval('var q=1');delete q;eval('var q=2');return q}return f()})()",
            "2",
        ),
    ] {
        check(js, expected);
    }
}

/// What `out` is after a module that may ask for this one other.
#[track_caller]
fn run_module(js: &str, other: &str) -> String {
    let mut page = Page::new(&format!("<script type=module>{js}</script>"));
    page.run("var out = 'nothing'; onerror = m => { out = m }");
    let arena = page.arena.clone();
    let node = {
        let arena = arena.borrow();
        let mut all = arena.descendants(arena.document());
        all.find(|n| arena.get(*n).is_some_and(|n| n.is_html("script")))
            .expect("the page has a script")
    };
    let id = page.host.begin_module(node).expect("it is a module");
    while !page.host.is_module_here(id) {
        for ask in page.host.take_asks() {
            if let px_script::Ask::Module(import) = ask {
                let at = import.address.clone();
                page.host.module_came(&at, import.json, Some((other, &at)));
            }
        }
    }
    page.host.run_module(id);
    page.run("String(out)")
}

/// The same, for the programs that are made of parts.
#[test]
fn parts_of_programs_are_read_as_others_read_them() {
    let part = "export let of = 1, async = 2, from = 3, using = 4; export default 5; let last = 6; export { last }";
    for (js, expected) in [
        ("import { of } from './p.js'; out = of", "1"),
        (
            "import async, { of, using as u, async as as } from './p.js'; out = [async, of, u, as].join()",
            "5,1,4,2",
        ),
        (
            "import of, { last } from './p.js'; out = [of, last].join()",
            "5,6",
        ),
        (
            "import using, { from, async } from './p.js'; out = [using, from, async].join()",
            "5,3,2",
        ),
        ("export default async () => 1; out = 'arrow'", "arrow"),
        ("export default async x => x; out = 'arrow'", "arrow"),
        ("out = 'end'; let x; export { x }", "end"),
    ] {
        assert_eq!(run_module(js, part), expected, "{js}");
    }
}

/// JSON is read as it is, however deep it goes, and not by way of a program. What each text
/// is comes from another engine.
#[test]
fn json_is_read_for_what_it_is() {
    let show = "const show = v => typeof v === 'object' && v
          ? JSON.stringify(v, (k, x) => Object.is(x, -0) ? '-0' : x) + Object.keys(v)
          : Object.is(v, -0) ? '-0' : typeof v === 'string' ? escape(v) : String(v);
        const of = text => { try { return show(JSON.parse(text)); } catch (e) { return e.name; } };";
    let mut p = Page::new("");
    p.run(show);
    for (text, want) in [
        ("0", "0"),
        ("-0", "-0"),
        ("1.0", "1"),
        ("-12.5e-1", "-1.25"),
        ("1234567890", "1234567890"),
        ("12345678901234567890", "12345678901234567000"),
        ("1e400", "Infinity"),
        ("5e-324", "5e-324"),
        ("true", "true"),
        ("null", "null"),
        (r#""""#, ""),
        (r#""\u0041\n\/\\\"""#, "A%0A/%5C%22"),
        (r#""\ud83d\ude00é漢""#, "%uD83D%uDE00%E9%u6F22"),
        (r#""\ud800""#, "%uD800"),
        ("[ ]", "[]"),
        (" \t\r\n[1, [2]]\n ", "[1,[2]]0,1"),
        ("{ }", "{}"),
        (r#"{"a":1,"a":2,"b":{"a":3}}"#, r#"{"a":2,"b":{"a":3}}a,b"#),
        (
            r#"{"2":1,"1":2,"b":3,"01":4}"#,
            r#"{"1":2,"2":1,"b":3,"01":4}1,2,b,01"#,
        ),
        (
            r#"{"__proto__":[1],"constructor":5}"#,
            r#"{"__proto__":[1],"constructor":5}__proto__,constructor"#,
        ),
        (r#"{"":0,"é":1}"#, r#"{"":0,"é":1},é"#),
    ] {
        assert_eq!(
            p.run(&format!("of({text:?})").replace("\\u{", "\\\\u{")),
            want,
            "{text}"
        );
    }
    for text in [
        "",
        " ",
        "01",
        "-",
        "1.",
        ".5",
        "1e",
        "+1",
        "1 2",
        "0x1",
        "NaN",
        "'a'",
        "\"a",
        "\"\\",
        "\"\\x41\"",
        "\"\\u00g0\"",
        "\"\\u12\"",
        "\"a\nb\"",
        "[1,]",
        "[,1]",
        "[1 2]",
        "[",
        "]",
        "[1}",
        "\u{a0}[]",
        "\u{feff}[]",
        "{a:1}",
        "{\"a\"}",
        "{\"a\":}",
        "{\"a\":1,}",
        "{\"a\":1",
        "tru",
        "truex",
        "undefined",
    ] {
        let js = text.replace('\\', "\\\\").replace('\n', "\\n");
        assert_eq!(p.run(&format!("of(`{js}`)")), "SyntaxError", "{text}");
    }
    check(
        "(function(){let n=0;for(let v=JSON.parse('['.repeat(5e3)+']'.repeat(5e3));v;v=v[0])n++;return n})()",
        "5000",
    );
    check(
        "(function(){let r=[];let v=JSON.parse('{\"a\":[1.0,\"x\",{\"b\":-0}],\"c\":1e2,\"d\":{}}',function(k,v,c){r.push(k+'='+(c.source??'-'));return k==='c'?undefined:k==='1'?7:v});return r.join()+JSON.stringify(v)})()",
        "0=1.0,1=\"x\",b=-0,2=-,a=-,c=1e2,d=-,=-{\"a\":[1,7,{\"b\":0}],\"d\":{}}",
    );
}

/// Lists are changed and copied all at once where nobody can tell, and by the letter of the
/// language where a program could.
#[test]
fn lists_change_in_one_go_only_where_nobody_can_tell() {
    check(
        "(function(){let r=[],a=[1,2,3];r.push(a.splice(1,1,'x',4.5),a.unshift(0,-1),a.shift(),a.pop(),a,a.indexOf('x'),a.includes(4.5),a.slice(-2),[9,...a,...a].length,a.concat([1],2,[[3]]).length);return JSON.stringify(r)})()",
        r#"[[2],6,0,3,[-1,1,"x",4.5],2,true,["x",4.5],9,7]"#,
    );
    // One that is shut, one with a hole, one with a getter, and one of a kind of its own.
    check(
        "(function(){let r=[];for(let a of [Object.freeze([1,2]),Object.preventExtensions([1,2]),Object.defineProperty([1,2],'length',{writable:false})]){for(let f of [()=>a.unshift(0),()=>a.splice(0,1),()=>a.pop()]){try{f();r.push('ok')}catch(e){r.push(e.name)}}r.push(a.join())}return r.join('|')})()",
        "TypeError|TypeError|TypeError|1,2|TypeError|ok|ok||TypeError|TypeError|TypeError|2,",
    );
    check(
        "(function(){let a=[1,,3];a.unshift(0);let b=Object.defineProperty([1,2],0,{get:()=>'g',configurable:true}),c=b.slice();class S extends Array{}let s=S.from([1,2,3]),t=s.splice(0,2);return [2 in a,a.length,c.join(),t instanceof S,t.length,s.length].join()})()",
        "false,4,g,2,true,2,1",
    );
    // What a prototype has says what comes of an element that is not there.
    check(
        "(function(){let log=[];Object.defineProperty(Array.prototype,2,{set(v){log.push(v)},configurable:true});let a=[1,2],b=[1,2];a.unshift(0);b.push(3);let has=a.hasOwnProperty(2);delete Array.prototype[2];return [log.join(),a.length,has].join('|')})()",
        "2,3|3|false",
    );
    check(
        "(function(){let P=Object.getPrototypeOf([][Symbol.iterator]()),next=P.next,n=0;P.next=function(){n++;return next.call(this)};let a=[...[1,2]];P.next=next;return a.join()+n})()",
        "1,23",
    );
}

/// All matches of a pattern are looked for at once where nobody can tell.
#[test]
fn a_pattern_is_put_to_a_text_once_only_where_nobody_can_tell() {
    check(
        "['aXbXc'.replace(/x/gi,'-'),'abc'.replace(/(b)|z/,'[$1$&$`$\\']'),'abab'.replace(/(a)(z)?/g,(...a)=>a.join('.')),'é漢'.replace(/é/,'漢'),'abc'.replace(/(?:)/g,'-'),'a1b22'.split(/(\\d+)/).join('|'),'abc'.split(/(?:)/,2).join(),''.split(/x/).length,''.split(/x?/).length,'a b'.match(/\\w/g).join(),'😀x'.split(/(?:)/u).length].join(' ')",
        "a-b-c a[bbac]c a.a..0.ababba.a..2.ababb 漢漢 -a-b-c- a|1|b|22| a,b 1 0 a,b 2",
    );
    check(
        "(function(){let r=[],p=/b/g;p.exec=function(s){r.push('x');return RegExp.prototype.exec.call(this,s)};r.push('abab'.replace(p,'c'));class R extends RegExp{exec(s){r.push('y');return super.exec(s)}}r.push('ab'.split(new R('b')).length);let q=/b/;q.lastIndex={valueOf(){r.push('v');return 0}};r.push('ab'.replace(q,'c'));return r.join()})()",
        "x,x,x,acac,y,y,2,v,ac",
    );
    // A text with no place to part is gone through once and not from every letter.
    check("'x'.repeat(200000).split(/\\n/).length", "1");
}

/// An object gets its first properties all at once, and is what it would have been otherwise.
#[test]
fn an_object_that_is_made_in_one_go_is_the_same_object() {
    check(
        "(function(){let r=[],s=v=>r.push(JSON.stringify(v));s({a:1,b:2,a:3,c:4});s({b:1,1:1,a:2,0:3});s({'':2,'-1':3,'01':4});let __proto__=5,p={a:1,__proto__,b:2};s([Object.keys(p),p.__proto__]);let q={a:1,b:2,__proto__:{z:9}};s([q.z,Object.keys(q)]);let m={f:function(){},g:()=>1,h(){return super.toString===Object.prototype.toString}};s([m.f.name,m.g.name,m.h()]);return r.join(' ')})()",
        r#"{"a":3,"b":2,"c":4} {"0":3,"1":1,"b":1,"a":2} {"":2,"-1":3,"01":4} [["a","__proto__","b"],5] [9,["a","b"]] ["f","g",true]"#,
    );
    // Values that throw, wait or read the thing that is being replaced.
    check(
        "(function(){let l=[],L=x=>(l.push(x),x);try{({a:L(1),b:(()=>{throw 1})(),c:L(3)})}catch(e){l.push('t')}let o={a:1,b:2};o={a:o.b,b:o.a,c:{d:o.a,e:{f:o.b,g:3}}};function*g(){return {a:yield 1,b:yield 2,c:{d:yield 3,e:5}}}let i=g();i.next();i.next('A');i.next('B');return JSON.stringify([l,o,i.next('C').value])})()",
        r#"[[1,"t"],{"a":2,"b":1,"c":{"d":1,"e":{"f":2,"g":3}}},{"a":"A","b":"B","c":{"d":"C","e":5}}]"#,
    );
    // What one object goes through is nothing to the next from the same place.
    check(
        "(function(){let f=()=>({a:1,b:2}),x=f(),y=f();x.c=1;delete y.a;Object.freeze(f()).a=9;Object.setPrototypeOf(f(),{q:1});Object.defineProperty(Object.prototype,'a',{set(){throw 1},configurable:true});let z=f();delete Object.prototype.a;return JSON.stringify([x,y,z,Object.getOwnPropertyDescriptor(z,'a')])})()",
        r#"[{"a":1,"b":2,"c":1},{"b":2},{"a":1,"b":2},{"value":1,"writable":true,"enumerable":true,"configurable":true}]"#,
    );
    // A property that is written at a place that has given others one before.
    check(
        "(function(){let P={},S=function(){this.a=1;this.c=3},l=[new S];S.prototype=P;l.push(new S,new S);Object.defineProperty(P,'c',{value:1,writable:false,configurable:true});l.push(new S);Object.defineProperty(P,'c',{set(v){this.d=v}});l.push(new S);let set=(o,v)=>{o.x=v;return o};for(let o of [{},{},Object.preventExtensions({}),Object.freeze({x:7}),[]])l.push(set(o,1).x??null);return JSON.stringify(l)})()",
        r#"[{"a":1,"c":3},{"a":1,"c":3},{"a":1,"c":3},{"a":1},{"a":1,"d":3},1,1,null,7,1]"#,
    );
}

#[test]
fn whose_an_object_is_and_what_a_class_keeps_to_itself() {
    check(
        "(() => {
        const out = [];
        class A { #own = 1; static has(o) { return #own in o } get own() { return this.#own } }
        class B extends A { m() { return () => super.own + 1 } }
        class C { m() { return this instanceof C } }
        const b = new B;
        out.push(b instanceof A, b instanceof B, b instanceof C, A.has(b), A.has({}));
        out.push(b.m()(), new C().m(), 5 instanceof Object);
        const odd = { [Symbol.hasInstance]: v => v === 7 };
        out.push(7 instanceof odd, 8 instanceof odd, b instanceof A.bind(null));
        class D { static [Symbol.hasInstance](v) { return v === 1 } }
        out.push(1 instanceof D, new D instanceof D);
        for (const what of [{}, () => 1, 1]) {
            try { out.push(b instanceof what) } catch (e) { out.push(e.name) }
        }
        let n = 2147483647, m = -2147483648, f = 1.5, big = 5n, o = { valueOf: () => 3 };
        out.push(n++, n, m--, m, f++, f, --big, o++, o);
        return out.join() })()",
        "true,true,false,true,false,2,true,false,true,false,true,true,false,\
         TypeError,TypeError,TypeError,2147483647,2147483648,-2147483648,-2147483649,\
         1.5,2.5,4,3,4",
    );
}

/// The language leaves it to the engine whether a date says the name of its zone. All others do.
#[test]
fn a_date_names_its_time_zone() {
    check(
        "let d = new Date(0); String(d) + '|' + /\\((.*)\\)/.exec(d.toTimeString())[1] + '|' + (new Date(String(d)) - d)",
        "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)|Coordinated Universal Time|0",
    );
}

/// The language names three ways to write a date and leaves the others to the engine. These
/// are what other engines make of them, and what countdowns and order dates are written in.
#[test]
fn dates_are_read_as_people_write_them() {
    let at = |js: &str, want: &str| {
        check(
            &format!(
                "(d => isNaN(d) ? 'none' : d.toISOString().replace('.000Z', ''))(new Date('{js}'))"
            ),
            want,
        );
    };
    for same in [
        "Dec 25, 2025 23:59:59",
        "December 25, 2025 23:59:59",
        "25 Dec 2025 23:59:59",
        "Thu Dec 25 2025 23:59:59",
        "Thursday, December 25, 2025 11:59:59 PM",
        "Dec 25 2025 11:59:59 pm",
        "12/25/2025 23:59:59",
        "12/25/25 23:59:59",
        "2025/12/25 23:59:59",
        "2025-12-25 23:59:59",
        "12-25-2025 23:59:59",
        "2025-12-25 23:59:59Z",
        "2025-12-25T23:59:59.000000Z",
        "Dec 25 2025 23:59:59 UTC",
        "Dec 25 2025 15:59:59 PST",
        "Dec 25 2025 15:59:59 GMT-8",
        "Dec 25 2025 15:59:59 GMT-0800 (Pacific Standard Time)",
        "Dec 25, 2025, 15:59:59 -08:00",
        "2025-12-26T01:59:59+0200",
        "Fri, 26 Dec 2025 01:59:59 +0200",
        "12/25/2025, 11:59:59\\u202fPM",
    ] {
        at(same, "2025-12-25T23:59:59");
    }
    at("March 5, 2024", "2024-03-05T00:00:00");
    at("Tue, 5 Mar 2024 10:00:00 GMT", "2024-03-05T10:00:00");
    at("2024-3-5", "2024-03-05T00:00:00");
    at("5-Mar-2024", "2024-03-05T00:00:00");
    at("December 2025", "2025-12-01T00:00:00");
    at("1/2/99 5:06", "1999-01-02T05:06:00");
    at("1/2/2024 12:30 AM", "2024-01-02T00:30:00");
    at("2024-03-05 10:00:00.25", "2024-03-05T10:00:00.250Z");
    at("2024-03-05T10:00:00.1239Z", "2024-03-05T10:00:00.123Z");
    at("2024-02-30", "2024-03-01T00:00:00");
    for none in [
        "",
        "hello",
        "Dec",
        "25/12/2025",
        "2025-13-01",
        "12/25/2025 25:00",
        "12/25/2025 13:00 PM",
        "2025-12-25T10:00 people",
        "10:00",
        "1 2 3 4",
        "2025-12-25T25:00:00Z",
        "12/25/2025 10:00 GMT-12345",
        "undefined",
        "NaN",
    ] {
        at(none, "none");
    }
}

#[test]
fn a_set_that_is_cleared_goes_on_with_what_is_put_in_after() {
    check(
        "let s = new Set([1, 2, 3]), i = s.values(), o = [i.next().value]; s.clear(); s.add(9).add(1); \
         for (const x of i) o.push(x); let m = new Map([[1, 1], [2, 2]]); \
         m.forEach((v, k) => { o.push(k); if (k < 3) { m.clear(); m.set(k + 2, 0) } }); \
         let n = 0; const t = new Set([1]); for (const x of t) { if (++n < 5) { t.clear(); t.add(x) } } \
         [o, s.size, [...s], m.size, n].join()",
        "1,9,1,1,3,2,9,1,1,5",
    );
}

#[test]
fn an_object_grows_and_shrinks_past_the_few_values_it_has_room_for() {
    check(
        "const o = {}, want = []; \
         for (let i = 0; i < 9; i++) { o['k' + i] = i; want.push(i); } \
         const same = () => Object.values(o).join() === want.join(); \
         let ok = [same()]; \
         for (const i of [0, 4, 8, 2, 6, 1, 3]) { \
             delete o['k' + i]; want.splice(want.indexOf(i), 1); ok.push(same()); \
         } \
         o.a = 1; o.b = 2; o.c = 3; want.push(1, 2, 3); ok.push(same()); \
         Object.defineProperty(o, 'b', { get: () => 7, enumerable: true, configurable: true }); \
         want[3] = 7; ok.push(same()); \
         Object.defineProperty(o, 'b', { value: 8, enumerable: true }); want[3] = 8; ok.push(same()); \
         ok.every(x => x) + ' ' + ok.length + ' ' + Object.keys(o)",
        "true 11 k5,k7,a,b,c",
    );
}

#[test]
fn a_scope_keeps_all_its_names_however_many() {
    check(
        "function f(a, b, c, d, e) { \
             var x = 1; let y = 2; const z = 3; \
             eval('var w = 4, v = 5; var u = 6, t = 7;'); \
             { let a = 10, b = 20, c = 30, d = 40; \
               return () => [a++, b, c, d, e, x, y, z, w, v, u, t].join(); } \
         } \
         const g = f(1, 2, 3, 4, 50), h = f(1, 2, 3, 4, 60); \
         [g(), g(), h()].join(' ')",
        "10,20,30,40,50,1,2,3,4,5,6,7 11,20,30,40,50,1,2,3,4,5,6,7 10,20,30,40,60,1,2,3,4,5,6,7",
    );
}

#[test]
fn what_is_made_with_new_has_the_prototype_it_should() {
    check(
        "class A { constructor(x) { this.a = x; this.b = 2; this.c = 3; this.d = 4; this.e = 5; } } \
         class B extends A { f = 6; } \
         const b = new B(1); \
         function F() {} const one = new F; F.prototype = { hi: 1 }; const two = new F; \
         F.prototype = 3; const three = new F; \
         const p = new Proxy(F, { get: (t, k) => k === 'prototype' ? A.prototype : t[k] }); \
         [b instanceof A, Object.keys(b), one.hi, two.hi, \
          Object.getPrototypeOf(three) === Object.prototype, \
          Reflect.construct(F, [], p) instanceof A].join()",
        "true,a,b,c,d,e,f,,1,true,true",
    );
}

/// Without `u` a pattern is of units, also where it is written with escapes, as what looks for
/// emojis is.
#[test]
fn a_pair_of_escapes_is_two_units_unless_told_otherwise() {
    check(
        r"[/\ud83d\ude00/.test('\u{1f600}'), /^\ud83d\ude00$/.exec('\u{1f600}')[0].length,
           /\ud83d[\ude00-\ude4f]/.test('\u{1f600}'),
           new RegExp('[\\ud83c\\udffb-\\udfff]').test('\udffc'),
           /(?:\ud83c[\udffb-\udfff])?x/.exec('\u{1f3fb}x')[0].length,
           /[\ud83d\ude00]/.exec('\u{1f600}')[0].length, /[\ud83d\ude00]/u.exec('\u{1f600}')[0].length,
           /\\ud83d/.test('\\ud83d'), /\ud83d/.test('\u{1f600}'), /\ud83d/u.test('\u{1f600}'),
           /(?<a>\ud83d\ude00)\k<a>/.test('\u{1f600}\u{1f600}'), /\ud83d+/.source].join()",
        r"true,2,true,true,3,1,2,true,true,false,true,\ud83d+",
    );
}

/// A search that is through with a loop inside a loop goes back into it. What the inner one had
/// counted was lost then, and patterns like these never came to an end.
#[test]
fn a_loop_in_a_loop_that_matches_nothing_ends() {
    check(
        r"[/((.*)*)*0/s.exec('2'), /((|()){2}){2}Z/m.exec('A'), /((a*)*)*b/.exec('aaab')[0],
           /(?:(?:x*)+y*)+z/.test('xxyyxx')].map(String).join()",
        "null,null,aaab,false",
    );
}

/// `\W` has the sign for kelvin in it, whose small letter is `k`. That is no reason to take a
/// `k` for a sign, as what makes an address of a title (`/[\W_]+/gi`) shows.
#[test]
fn a_class_without_letters_has_none_when_capitals_do_not_count() {
    check(
        r"['Kids Socks & Sacks'.replace(/[\W_]+/gi, '-'), /[^\W]/i.test('s'), /[\W]/iu.test('K'),
           /[^\W_]+/iu.exec('sKs')[0], /[^a-z]/i.test('K'), /[a-z]/i.test('\u212a'),
           /[a-z]/iu.test('\u212a'), /\w/i.test('\u017f'), /\w/iu.test('\u017f'),
           /i/i.test('\u0131'), /[à-ý]+/i.exec('ÀÉ')[0]].join()",
        "Kids-Socks-Sacks,true,false,sKs,false,false,true,false,true,false,ÀÉ",
    );
}

/// Half a pair of units in a pattern, before something else that is written with an escape, and
/// in a text that can have no such half.
#[test]
fn half_a_pair_in_a_pattern_leaves_the_rest_as_it_is() {
    check(
        r"[/[\ud800-\udbff\u0000-\u00ff]/u.test('/'), /[\ud800-\udbff\u0000-\u00ff]/u.test('\u0101'),
           /[\ud800-\udbff.]/u.test('\xdf'), /\ude00*a/.exec('_a').index, /\ud83d?a/u.exec('_a').index,
           /\ude00*?a/.exec('_a').index, /\ud83d+/.test('_')].join()",
        "true,false,false,1,1,1,false",
    );
}

/// A group is open again for what is in it when a search goes back into it.
#[test]
fn a_group_that_names_itself_is_empty_there() {
    check(
        r"['__K1c'.split(/([\Wb1]{0,2}\1[^A]|A)\B/i).join('|'), /(a*\1b|c)+/.exec('aabc')[0],
           /[^A-Z*]+(?<n>[^-][\w-]*\1|é){2}/i.exec('\u0131\ncbB2c')[0].length].join()",
        "|_||_||K||1|c,aabc,7",
    );
}

/// Sets with the `v` flag, which newer programs use for what may be in an address or a name.
#[test]
fn sets_that_are_put_together_hold_what_they_say() {
    check(
        r"[/^[:;.,!?]+$/v.test('.,;:'), /[a&b]+/v.exec('xa&b')[0], /[\b]/v.test('\x08'), /[\b]/v.test('b'),
           /[^\q{a}]/v.test('a'), /^[\q{ab|c|}]$/v.test(''), /[\q{ab|c|}]+/v.exec('abcx')[0],
           /[^\P{Lu}--#]+/vi.exec('#')[0], /\P{Lu}/vi.test('a'), /\P{Lu}/ui.test('a'),
           /[\p{L}--[a-z]]+/v.exec('ab\u00e9')[0], /[\w&&\d]+/v.exec('ab12')[0], /[A--a]/vi.test('a'),
           /s/vi.test('\u017f'), /^.$/v.test('\u{1f600}'), /\p{RGI_Emoji}/v.exec('\u{1f468}\u200d\u{1f469}\u200d\u{1f467}')[0].length,
           /\u{61}/.test('a'), /\u{61}/u.test('a'), /\u+041/.test('uu041')].join()",
        "true,a&b,true,false,false,true,abc,#,false,true,\u{e9},12,false,true,true,8,false,true,true",
    );
    for bad in [
        r"[^\\q{ab}]",
        "[a::]",
        "[a&&&b]",
        "[a-z&&b]",
        "[(]",
        r"[^\\p{RGI_Emoji}]",
    ] {
        check(
            &format!(
                "(() => {{ try {{ new RegExp('{bad}', 'v') }} catch (e) {{ return e.name }} }})()"
            ),
            "SyntaxError",
        );
    }
}

/// Numbers that were compared with what another engine makes of them.
#[test]
fn numbers_come_out_as_they_do_elsewhere() {
    // Of two that are as near the greater one, also where 100 places are not enough.
    check(
        "[2.5.toExponential(0), (-2.5).toExponential(0), 1.005.toPrecision(50), \
          5e-324.toPrecision(2), 1e-200.toPrecision(3), 25..toPrecision(1)].join()",
        "3e+0,-3e+0,1.0049999999999998934185896359849721193313598632813,4.9e-324,1.00e-200,3e+1",
    );
    // The low bits of numbers that no integer type holds.
    check(
        "[new Int8Array([1e20, 257, -129]), new Uint8Array([1e21, -1]), \
          new Int16Array([1e21, 65535]), new Uint16Array([1e21, -1])].join('|')",
        "0,1,127|0,255|0,-1|0,65535",
    );
    check(
        "[1 ** NaN, (-1) ** Infinity, 2 ** 0.5, 10 ** 25, 10 ** -5].join()",
        "NaN,NaN,1.4142135623730951,1e+25,0.00001",
    );
    check(
        "['1_000', '+-1', '0x-5', '-', ' -12 ', '0b101', ''].map(t => { try { return BigInt(t) } catch (e) { return e.name } }).join()",
        "SyntaxError,SyntaxError,SyntaxError,SyntaxError,-12,5,0",
    );
    check(
        "new Date('2020-01-01T00:00:00z').getTime()",
        "1577836800000",
    );
}

/// `new Function`: what it is made of, what may be in it, and what it says of itself. Programs
/// that make a page's parts out of texts use it, some with a pattern for what they are given.
#[test]
fn a_function_made_of_texts_is_one_of_any_other_kind() {
    check(
        r"[new Function('{a}', '[b]', '...c', 'return a + b + c.length')({a: 1}, [2], 3, 4),
           new Function('a = () => 1', 'b', 'return [a, function  q( x ) { }, class { z( ) {} }]')().join('|'),
           String(new Function('a', 'b', 'return a')), String(new Function),
           String(Object.getPrototypeOf(async function* () {}).constructor('await 1'))].join('~')",
        "5~() => 1|function  q( x ) { }|class { z( ) {} }~function anonymous(a,b\n) {\nreturn a\n}~\
         function anonymous(\n) {\n\n}~async function* anonymous(\n) {\nawait 1\n}",
    );
    // The texts are looked at one by one: none of them ends the function.
    for bad in [
        "'a){ }, function(b', ''",
        "'}); (function(){'",
        "'', '} {'",
        "'/*', '*/) {'",
        "'a', ')', '1'",
        "'', '//x\\n}//'",
        "'yield', '\"use strict\"'",
    ] {
        let js = format!(
            "(() => {{ try {{ return String(new Function({bad})) }} catch (e) {{ return e.name }} }})()"
        );
        check(&js, "SyntaxError");
    }
}

/// The text of a function ends where it does, also when that is a template or a pattern.
#[test]
fn a_function_says_all_of_its_text() {
    check(
        r"[x=>`a${1}`, x=>x`a${1}b`, x=>/a/g, x=>x=>`${x}`].join(' ')",
        "x=>`a${1}` x=>x`a${1}b` x=>/a/g x=>x=>`${x}`",
    );
}

/// What goes through an iterator lets go of it once, however it is left: by a throw, `break`,
/// `return` or a generator's `return()`, and also when the letting go throws. A page could end its
/// own process before, by catching what an iterator throws in the middle of a loop.
#[test]
fn an_iterator_is_let_go_of_once() {
    let js = |body: &str| {
        format!(
            r#"(() => {{
            const log = [], t = x => log.push(x);
            const I = (n, c, bad) => {{ let i = 0; return {{
                [Symbol.iterator]() {{ return this }},
                next() {{ t(n + i); if (bad === i) throw n; return {{ done: i >= c, value: i++ }} }},
                return() {{ t(n + "<"); if (bad === "end") throw n; return {{}} }} }} }};
            {body}
            return log.join(" ") }})()"#
        )
    };
    let all = [
        // An iterator that is done is not asked again.
        ("const [a, b, , ...c] = I('A', 1); t(c.length)", "A0 A1 0"),
        // What throws in a pattern leaves the loop around it as it was.
        (
            "for (const x of I('A', 2)) { try { const [a, b] = I('B', 3, 1) } catch (e) { t('c' + e) } }",
            "A0 B0 B1 cB A1 B0 B1 cB A2",
        ),
        (
            "for (const x of I('A', 1)) { try { const [...b] = I('B', 3, 1) } catch (e) { t('c' + e) } }",
            "A0 B0 B1 cB A1",
        ),
        // So does what throws as an inner loop is left.
        (
            "for (const x of I('A', 2)) { try { for (const y of I('B', 3, 'end')) break } catch (e) { t('c' + e) } }",
            "A0 B0 B< cB A1 B0 B< cB A2",
        ),
        (
            "for (const x of I('A', 1)) { try { out: for (const y of I('B', 3, 'end')) { \
             try { for (const z of I('C', 3)) break out } catch { t('no') } } } catch (e) { t('c' + e) } }",
            "A0 B0 C0 C< B< cB A1",
        ),
        // A generator that is told to return leaves all of its loops.
        (
            "function* g() { for (const x of I('A', 2)) for (const k in { q: 1 }) for (const y of I('B', 2)) { \
             try { yield y } finally { t('f') } } } for (const v of g()) break; \
             const h = g(); h.next(); t(JSON.stringify(h.return(7))); t(h.next().done)",
            "A0 B0 f B< A< A0 B0 f B< A< {\"value\":7,\"done\":true} true",
        ),
        (
            "function* g() { for (const x of I('A', 3)) { yield* [5, 6] } } const h = g(); h.next(); \
             t(JSON.stringify(h.return(4)))",
            "A0 A< {\"value\":4,\"done\":true}",
        ),
    ];
    for (body, expected) in all {
        check(&js(body), expected);
    }
}

/// `eval` in a method sees the names around the method. It got others, or ended the process.
#[test]
fn eval_in_a_method_sees_what_is_around_it() {
    check(
        r#"(() => { let a = "A", b = "B", c = "C";
          const o = { get x() { return eval("b") }, y(q) { return eval("a + b + c + q") } };
          class Z { static s = eval("b + c"); #p = () => eval("c"); p() { return this.#p() }
            static { let q = 1; this.t = () => eval("b + q") } }
          return [o.x, o.y(1), Z.s, new Z().p(), Z.t()].join() })()"#,
        "B,ABC1,BC,C,B1",
    );
}

/// Nothing is written to a name before its `let`.
#[test]
fn a_name_is_not_written_before_it_is_there() {
    for body in [
        "v = 1; let v",
        "{ ({ v } = { v: 1 }); let v }",
        "for (let v of [v = 1]);",
        "for (v of [1]); let v",
        "'use strict'; for (nobody of [1]);",
    ] {
        check(
            &format!(
                "(function () {{ try {{ (function () {{ {body} }})() }} catch (e) {{ return e.name }} }})()"
            ),
            "ReferenceError",
        );
    }
}

/// Words that are names in most places are names there: what makes programs small calls things
/// `of`, too.
#[test]
fn words_that_can_be_names_are_names() {
    check(
        "[(of => of + 1)(1), (async => async + 1)(2), [3].map(of => of), \
          (() => { of: for (;;) { async: for (;;) break of } return 4 })(), \
          (() => { var async = 8, b = 2, g = 1; return async / b / g })(), \
          (() => { var let_ = 0; class A { async\n e() { return 5 } } return new A().e() })()].join()",
        "2,3,3,4,4,5",
    );
    for bad in [
        "let [a b] = c",
        "let [a...b] = c",
        "let {a b} = c",
        "let [[a]b] = c",
    ] {
        let js = format!(
            "(() => {{ try {{ new Function('{bad}') }} catch (e) {{ return e.name }} }})()"
        );
        check(&js, "SyntaxError");
    }
}

/// A statement can end with a `;` at the start of the next line. An `else` after it is still
/// the one of its `if`.
#[test]
fn a_statement_can_end_on_the_next_line() {
    check(
        "(a => { let r = 0; if (a) r = 1\n;else r = 2\n; do r++\n;while (r < 5)\n for (;;) { if (a) break\n;else continue\n;}\n\
          if (!a) return 0\n;else return r\n\n;})(1)",
        "5",
    );
    check(
        "(() => { let a, b, c, o = {}; [(a), ...(o.x)] = [1, 2]; ({ q: (b), r: (o.y) } = { q: 3, r: 4 }); \
        return [a, b, o.x, o.y].join() })()",
        "1,3,2,4",
    );
}

/// What was found last is there to read, as programs that write dates by a format do.
#[test]
fn what_a_pattern_found_last_can_be_read() {
    check(
        r#"(() => {
          const written = (d, f) => {
            if (/(y+)/.test(f)) f = f.replace(RegExp.$1, (d.y + "").substr(4 - RegExp.$1.length));
            const o = { "M+": d.m, "d+": d.d };
            for (const k in o) if (new RegExp("(" + k + ")").test(f))
              f = f.replace(RegExp.$1, RegExp.$1.length == 1 ? o[k] : ("00" + o[k]).substr(("" + o[k]).length));
            return f;
          };
          const all = () => [RegExp.$1, RegExp.$2, RegExp.lastMatch, RegExp["$&"], RegExp.lastParen, RegExp.input,
            RegExp.leftContext, RegExp["$'"]].join();
          const out = [written({ y: 2026, m: 3, d: 14 }, "yyyy-MM-dd"), written({ y: 2026, m: 3, d: 14 }, "d.M.yy")];
          /(b)(x)?/.exec("abc"); out.push(all());
          /nothing/.test("here"); out.push(RegExp.$1);
          "a1b22c".replace(/([a-z])(\d+)/g, ""); out.push(all());
          "a1b22c".match(/(\d)/g); out.push(RegExp.$1);
          "x-y_z".split(/([-_])/); out.push(RegExp.$1);
          RegExp.$1 = 5; out.push(RegExp.$1, Object.keys(RegExp).length);
          return out.join("|") })()"#,
        "2026-03-14|14.3.26|b,,b,b,,abc,a,c|b|b,22,b22,b22,22,a1b22c,a1,c|2|_|_|0",
    );
}

/// Three places where the specification was changed of late. Programs that bring parts of the
/// language along put theirs in the place of ours where ours is as before.
#[test]
fn late_changes_to_the_language_are_in() {
    check(
        "(() => { let r = []; \
          [].sort.call(Object.defineProperty({ length: 1 }, 0, { get() { r.push('looked') } })); \
          const p = Promise.resolve(); r.push(Promise.try(() => p) === p); \
          for (const n of ['take', 'drop']) \
            try { Iterator.prototype[n].call({ next() {} }, 2 ** 53) } catch (e) { r.push(e.name) } \
          return r.join() })()",
        "true,RangeError,RangeError",
    );
}
