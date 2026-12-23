//! What the published version of the script engine gets wrong and our copy of it gets right
//! (ADR 070). When all of this passes with the engine as its makers publish it, the copy in
//! `third_party` can go.
//!
//! What is expected here is what the language says, and what another engine answers.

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
