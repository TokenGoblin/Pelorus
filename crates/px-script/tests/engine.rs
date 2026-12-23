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
