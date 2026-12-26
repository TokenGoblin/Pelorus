//! The Boa glue emitter: `ir::Bindings` to `boa.rs`, the code that exposes the
//! host traits of `host.rs` to script.
//!
//! This crate does not depend on `boa_engine` (ADR 040: only `px-script`
//! links it). The emitter writes text; the consumer compiles it against
//! `boa_engine =0.22.0` next to `host.rs`, both as modules of one parent
//! (`boa.rs` starts with `use super::host::*;`).
//!
//! # Shape of the emitted glue
//!
//! * A platform object is a Boa object whose native data is the tuple
//!   `Wrapped = (index, generation, interface index)`. A tuple, because
//!   `Trace` cannot be derived without `unsafe` and a tuple of integers
//!   already implements both `Trace` and `JsData`. No pointer is stored: the
//!   host resolves the handle on every call and a stale one is an `Err`.
//! * One handle has one script object, for as long as either is around: see
//!   `Glue` in the prelude.
//! * One `fn` per operation, attribute accessor and constructor, generic over
//!   `H: ScriptHost`, installed by `install::<H>`. The host lives in
//!   `HostSlot<H>` (`Rc<RefCell<H>>`) in the context's host-defined data; a
//!   re-entrant call finds it borrowed and throws instead of aliasing.
//! * What runs script (`[PxEngine]`) is a method of `ScriptHost` that gets the
//!   context and the host not borrowed.
//! * An object with indexed or named properties is a `Proxy` around the
//!   platform object. `boa_engine` has no other public way to make one.
//! * Values are converted by the WebIDL algorithms (`conv_int` is section
//!   3.2.4's ConvertToInt). A member whose signature needs a conversion this
//!   emitter does not have is not installed, and is listed in
//!   `UNSUPPORTED`, so the gap is data, not a silent hole.

use super::{
    Claims, EmitError, Emitter, Gen, OutputFile, event_init, event_member, is_event_handler,
    snake_case, type_ident, value_ident,
};
use crate::ast::{BufferType, Special, StringType};
use crate::ir::{
    ArgBinding, AttrBinding, Bindings, CollectionKind, Conv, DictionaryBinding, IntMode,
    InterfaceBinding, IrConst, IrDefault, Overload, Reflect, ReflectRule, UnionConv, UnionStep,
};
use crate::resolve::ContainerKind;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// Emits `boa.rs`.
pub struct BoaGlueEmitter;

impl Emitter for BoaGlueEmitter {
    fn name(&self) -> &'static str {
        "boa-glue"
    }

    fn emit(&self, b: &Bindings) -> Result<Vec<OutputFile>, EmitError> {
        let text = BoaGen::new(b).run();
        Ok(vec![OutputFile {
            path: "boa.rs".to_owned(),
            contents: text,
        }])
    }
}

/// Host-trait method names of one interface, in the order `RustHostEmitter`
/// claims them. `tests/boa_glue.rs` checks every name the glue calls exists in
/// `host.rs`, so a drift between the two fails a test.
#[derive(Default)]
struct HostNames {
    ctors: Vec<String>,
    /// (getter, setter) per attribute, parallel to `attributes`.
    attrs: Vec<(String, Option<String>)>,
    stringifier: Option<String>,
    /// Per operation, one name per overload.
    ops: Vec<Vec<String>>,
    entry: String,
}

fn host_names(i: &InterfaceBinding) -> HostNames {
    let mut claims = Claims::new();
    let mut n = HostNames::default();
    for _ in &i.constructors {
        n.ctors.push(claims.claim("construct".to_owned()));
    }
    for a in &i.attributes {
        let g = value_ident(&claims.claim(snake_case(&a.name)));
        let s = (!a.readonly && a.flags.put_forwards.is_none())
            .then(|| value_ident(&claims.claim(format!("set_{}", snake_case(&a.name)))));
        n.attrs.push((g, s));
    }
    if i.has_bare_stringifier {
        n.stringifier = Some(value_ident(&claims.claim("stringifier".to_owned())));
    }
    for op in &i.operations {
        let base = match (&op.name, op.special) {
            (Some(x), _) => snake_case(x),
            (None, Some(Special::Getter)) => "anonymous_getter".into(),
            (None, Some(Special::Setter)) => "anonymous_setter".into(),
            (None, Some(Special::Deleter)) => "anonymous_deleter".into(),
            (None, None) => "anonymous".into(),
        };
        let mut v = Vec::new();
        for k in 0..op.overloads.len() {
            let ident = if k == 0 {
                base.clone()
            } else {
                format!("{base}_{k}")
            };
            v.push(value_ident(&claims.claim(ident)));
        }
        n.ops.push(v);
    }
    n.entry = claims.claim("iterable_entry".to_owned());
    n
}

/// How a native function reaches the implementation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// `with_host`, then an expression over `h`.
    Host,
    /// A `ScriptHost` method that gets the context.
    Engine,
}

/// The functions behind the indexed and named properties of an interface.
#[derive(Clone, Default)]
struct Exotic {
    length: Option<String>,
    item: Option<String>,
    set_item: Option<String>,
    named: Option<String>,
    set_named: Option<String>,
    delete_named: Option<String>,
    /// `H::supported_names_of_x`, called with the target.
    names: Option<String>,
    overrides: bool,
    unlisted: bool,
}

struct BoaGen<'a> {
    b: &'a Bindings,
    out: String,
    /// "Interface.member: reason".
    unsupported: Vec<String>,
    /// Statements for `install`.
    install: String,
    /// Methods of `ScriptHost` the bindings ask for.
    host_methods: String,
    exotics: BTreeMap<String, Exotic>,
}

/// The generated expression, or why there is none.
type Expr = Result<String, String>;

impl<'a> BoaGen<'a> {
    fn new(b: &'a Bindings) -> Self {
        BoaGen {
            b,
            out: String::new(),
            unsupported: Vec::new(),
            install: String::new(),
            host_methods: String::new(),
            exotics: BTreeMap::new(),
        }
    }

    fn w(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    /// The names the host emitter gives to types.
    fn types(&self) -> Gen<'a> {
        Gen {
            b: self.b,
            unions: BTreeMap::new(),
            out: String::new(),
        }
    }

    fn iface_known(&self, n: &str) -> bool {
        self.b
            .interfaces
            .iter()
            .any(|i| i.name == n && i.kind != ContainerKind::CallbackInterface)
    }

    /// Expression of the Rust host type for the script value `v` (`&JsValue`).
    fn convert_in(&self, c: &Conv, v: &str) -> Expr {
        Ok(match c {
            Conv::Boolean => format!("{v}.to_boolean()"),
            Conv::Integer { bits, signed, mode } => {
                let m = match mode {
                    IntMode::Wrap => "Wrap",
                    IntMode::EnforceRange => "EnforceRange",
                    IntMode::Clamp => "Clamp",
                };
                format!(
                    "conv_int({v}, ctx, {bits}, {signed}, ConvMode::{m})? as {}",
                    super::int_type(*bits, *signed)
                )
            }
            Conv::Float {
                double,
                unrestricted,
            } => {
                let cast = if *double { "" } else { " as f32" };
                format!("conv_float({v}, ctx, {double}, {unrestricted})?{cast}")
            }
            Conv::String {
                kind,
                null_to_empty,
            } => match kind {
                StringType::ByteString => format!("conv_byte_string({v}, ctx)?"),
                _ => format!("conv_string({v}, ctx, {null_to_empty})?"),
            },
            Conv::Interface(n) if self.iface_known(n) => {
                let t = type_ident(n);
                format!("arg_handle::<H, {t}>(ctx, {v}, {t}::NAME)?")
            }
            Conv::Enum(n) => {
                let [before, after] = enum_or_error(n);
                format!("{before}&conv_string({v}, ctx, false)?{after}")
            }
            Conv::Any => format!("conv_any(ctx, {v})?"),
            Conv::Buffer { ty, .. } => format!("conv_bytes(ctx, {v}, {:?})?", ty.name()),
            Conv::Object => format!("rt::ObjectHandle(keep_object(ctx, {v})?)"),
            Conv::CallbackFunction(_) => {
                format!("rt::Callback::new(keep_callback(ctx, {v}, true)?)")
            }
            Conv::CallbackInterface(_) => {
                format!("rt::Callback::new(keep_callback(ctx, {v}, false)?)")
            }
            Conv::Dictionary(n) => {
                self.dictionary_ok(n)?;
                format!("{}::<H>(ctx, {v})?", dict_fn(n))
            }
            Conv::Union(u) => {
                self.union_ok(u)?;
                format!("{}::<H>(ctx, {v})?", union_fn(&self.types().label(c)))
            }
            Conv::Sequence(inner) | Conv::FrozenArray(inner) => {
                let e = self.convert_in(inner, "(&item)")?;
                format!(
                    "{{ let mut out = ::std::vec::Vec::new(); for item in iterate(ctx, {v})? {{ out.push({e}); }} out }}"
                )
            }
            Conv::Record { key, value } => {
                let key = match key {
                    StringType::ByteString => "conv_byte_string(&key, ctx)?",
                    _ => "conv_string(&key, ctx, false)?",
                };
                let e = self.convert_in(value, "(&item)")?;
                format!(
                    "{{ let mut out = ::std::vec::Vec::new(); for (key, item) in entries_of(ctx, {v})? {{ out.push(({key}, {e})); }} out }}"
                )
            }
            Conv::Nullable(inner) => {
                let e = self.convert_in(inner, v)?;
                let null = match &**inner {
                    Conv::CallbackFunction(n)
                        if self
                            .b
                            .callbacks
                            .iter()
                            .any(|c| &c.name == n && c.non_object_as_null) =>
                    {
                        format!("!{v}.is_object()")
                    }
                    _ => format!("{v}.is_null_or_undefined()"),
                };
                format!("if {null} {{ None }} else {{ Some({e}) }}")
            }
            other => {
                return Err(format!(
                    "no script-to-host conversion for {}",
                    kind_of(other)
                ));
            }
        })
    }

    fn dictionary_named(&self, n: &str) -> Option<&'a DictionaryBinding> {
        self.b.dictionaries.iter().find(|d| d.name == n)
    }

    /// Whether every member of the dictionary has a conversion.
    fn dictionary_ok(&self, n: &str) -> Result<(), String> {
        let mut at = self.dictionary_named(n);
        while let Some(d) = at {
            for m in &d.members {
                // One that has itself in it is judged by the rest of it.
                if !mentions(&m.conv, n) {
                    self.convert_in(&m.conv, "v")
                        .map_err(|e| format!("dictionary {n}, member `{}`: {e}", m.name))?;
                }
            }
            at = d.parent.as_deref().and_then(|p| self.dictionary_named(p));
        }
        Ok(())
    }

    fn union_ok(&self, u: &UnionConv) -> Result<(), String> {
        for m in &u.members {
            self.convert_in(m, "v")?;
        }
        Ok(())
    }

    /// Expression producing a `JsValue` from the host value `r`.
    fn convert_out(&self, c: &Conv, r: &str, depth: usize) -> Expr {
        Ok(match c {
            Conv::Undefined => format!("{{ let () = {r}; JsValue::undefined() }}"),
            Conv::Boolean => format!("JsValue::from({r})"),
            Conv::Integer { .. } | Conv::Float { .. } => format!("JsValue::from({r} as f64)"),
            Conv::String { kind, .. } => match kind {
                StringType::ByteString => format!(
                    "JsValue::from(JsString::from({r}.iter().map(|&b| char::from(b)).collect::<::std::string::String>()))"
                ),
                _ => format!("JsValue::from(JsString::from({r}.as_str()))"),
            },
            Conv::Enum(_) => format!("JsValue::from(JsString::from({r}.as_idl_str()))"),
            Conv::Interface(n) if self.iface_known(n) => {
                format!("wrap::<H, _>(ctx, {}::NAME, {r})?", type_ident(n))
            }
            Conv::Any => format!("platform_value::<H>(ctx, {r})?"),
            Conv::Buffer { ty, .. }
                if matches!(ty, BufferType::ArrayBuffer | BufferType::Uint8Array) =>
            {
                format!("bytes_out(ctx, {r}, {:?})?", ty.name())
            }
            Conv::Object => format!("kept_value(ctx, {r}.0)?"),
            Conv::CallbackFunction(_) | Conv::CallbackInterface(_) => {
                format!("kept_value(ctx, {r}.id)?")
            }
            Conv::Nullable(inner) => {
                let x = format!("x{depth}");
                let e = self.convert_out(inner, &x, depth + 1)?;
                format!("match {r} {{ None => JsValue::null(), Some({x}) => {e} }}")
            }
            Conv::Sequence(inner) | Conv::FrozenArray(inner) => {
                let x = format!("x{depth}");
                let e = self.convert_out(inner, &x, depth + 1)?;
                format!(
                    "{{ let mut items = ::std::vec::Vec::new(); for {x} in {r} {{ items.push({e}); }} JsValue::from(JsArray::from_iter(items, ctx)) }}"
                )
            }
            Conv::Union(u) => {
                let mut types = self.types();
                let name = types.rust_type(c);
                let variants = types.unions.get(&name).cloned().unwrap_or_default();
                let x = format!("x{depth}");
                let mut arms = String::new();
                for (m, (variant, _)) in u.members.iter().zip(&variants) {
                    let e = self.convert_out(m, &x, depth + 1)?;
                    let _ = write!(arms, "{name}::{variant}({x}) => {e}, ");
                }
                format!("match {r} {{ {arms}}}")
            }
            other => {
                return Err(format!(
                    "no host-to-script conversion for {}",
                    kind_of(other)
                ));
            }
        })
    }

    /// What an engine method takes or gives for this type: the script value
    /// itself where the engine layer has nothing to convert.
    fn is_raw(c: &Conv) -> bool {
        matches!(c, Conv::Any | Conv::Promise(_) | Conv::Object)
    }

    /// The statements binding `a0..` from `args`, and the call argument list.
    fn arg_prep(&self, o: &Overload, reach: Reach) -> Result<(String, String), String> {
        let mut pre = String::new();
        let mut names = Vec::new();
        for (k, a) in o.args.iter().enumerate() {
            let name = format!("a{k}");
            if reach == Reach::Engine && Self::is_raw(&a.conv) && a.variadic {
                let _ = writeln!(
                    pre,
                    "    let {name}: ::std::vec::Vec<JsValue> = args.iter().skip({k}).cloned().collect();"
                );
            } else if reach == Reach::Engine && Self::is_raw(&a.conv) {
                let _ = writeln!(
                    pre,
                    "    let {name} = args.get({k}).cloned().unwrap_or_default();"
                );
            } else {
                self.arg(&mut pre, &name, k, a)?;
            }
            names.push(name);
        }
        Ok((pre, names.join(", ")))
    }

    fn arg(&self, pre: &mut String, name: &str, k: usize, a: &ArgBinding) -> Result<(), String> {
        let wrap_err = |e: String| format!("argument `{}`: {e}", a.name);
        let e = self.convert_in(&a.conv, "v").map_err(wrap_err)?;
        if a.variadic {
            let _ = writeln!(
                pre,
                "    let mut {name} = ::std::vec::Vec::new();\n    for v in args.iter().skip({k}) {{ {name}.push({e}); }}"
            );
        } else if a.optional {
            let (some, none) = match &a.default {
                None => (format!("Some({e})"), "None".to_owned()),
                Some(d) => {
                    let d = self
                        .types()
                        .default_expr(&a.conv, d)
                        .map_err(|x| format!("argument `{}`: {}", a.name, x.message))?;
                    (e, d)
                }
            };
            let _ = writeln!(
                pre,
                "    let {name} = match args.get({k}) {{ Some(v) if !v.is_undefined() => {some}, _ => {none} }};"
            );
        } else {
            let _ = writeln!(
                pre,
                "    let {name} = {{ let v = args.get({k}).cloned().unwrap_or_default(); let v = &v; {e} }};"
            );
        }
        Ok(())
    }

    /// One native function for one overload. `call` is the host call, with
    /// `{args}` standing for the converted arguments (each preceded by a comma).
    /// `settles` when it may change something the host then has to see to.
    fn overload_fn(
        &self,
        fname: &str,
        o: &Overload,
        this_ty: Option<&str>,
        call: &str,
        shape: Shape,
    ) -> Result<String, String> {
        let (pre, args) = self.arg_prep(o, shape.reach)?;
        let r = if shape.reach == Reach::Engine && Self::is_raw(&o.ret) {
            "r".to_owned()
        } else {
            self.convert_out(&o.ret, "r", 0)?
        };
        let mut s = String::new();
        let _ = writeln!(
            s,
            "fn {fname}<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{"
        );
        let guard = shape.guard && o.required > 0;
        if o.args.is_empty() && !guard {
            s.push_str("    let _ = args;\n");
        }
        if shape.makes {
            s.push_str("    must_be_new(this)?;\n");
            let _ = writeln!(
                s,
                "    if let Some(realm) = left_behind(ctx) {{ return there(ctx, realm, {fname}::<H>, this, args); }}"
            );
        }
        if guard {
            let _ = writeln!(
                s,
                "    if args.len() < {} {{ return Err(type_error(\"not enough arguments\")); }}",
                o.required
            );
        }
        match this_ty {
            Some(t) => {
                if matches!(o.ret, Conv::FrozenArray(_)) {
                    s.push_str("    let owner = this;\n");
                }
                if t == "Range" && ident_of(fname).starts_with("se") {
                    s.push_str("    let asked = this;\n");
                }
                let _ = writeln!(
                    s,
                    "{}\n    let this = this_handle::<H, {t}>(ctx, this, {t}::NAME)?;",
                    away(fname)
                );
                match ident_of(fname) {
                    // A range goes where its ends are put.
                    name if t == "Range" && name.starts_with("se") => {
                        let _ = writeln!(
                            s,
                            "    if moves_there::<H>(ctx, asked, args)? {{ return {fname}::<H>(asked, args, ctx); }}"
                        );
                    }
                    // What is selected in a window is in its own page.
                    "addrange" | "collapse" | "extend" | "selectallchildren"
                    | "setbaseandextent" | "setposition"
                        if t == "Selection" =>
                    {
                        s.push_str("    if let Some(v) = args.first() && elsewhere(ctx, v)?.is_some() { return Ok(JsValue::undefined()); }\n");
                    }
                    name if TAKES.contains(&name) => {
                        s.push_str("    let args = &take_in::<H>(ctx, args, false)?;\n");
                    }
                    "importnode" | "serializetostring" => {
                        s.push_str("    let args = &take_in::<H>(ctx, args, true)?;\n");
                    }
                    // Nothing that is another page's is in one of this one.
                    name @ ("contains"
                    | "containsnode"
                    | "issamenode"
                    | "ispointinrange"
                    | "intersectsnode"
                    | "comparedocumentposition")
                        if t != "DOMTokenList" =>
                    {
                        let says = if name == "comparedocumentposition" {
                            "37"
                        } else {
                            "false"
                        };
                        let _ = writeln!(
                            s,
                            "    if let Some(v) = args.first() && elsewhere(ctx, v)?.is_some() {{ return Ok(JsValue::from({says})); }}"
                        );
                    }
                    // What watches a node of another page is made anew there.
                    "observe" | "unobserve" | "disconnect" if t != "PerformanceObserver" => {
                        let _ = writeln!(
                            s,
                            "    if watches_there::<H>(ctx, (this.index(), this.generation()), {t}::NAME, {:?}, args)? {{ return Ok(JsValue::undefined()); }}",
                            ident_of(fname)
                        );
                    }
                    // What goes through a tree is made where that is.
                    "createtreewalker" | "createnodeiterator" | "evaluate" => {
                        let _ = writeln!(
                            s,
                            "    if let Some((realm, document)) = document_of_first(ctx, args)? {{ return there(ctx, realm, {fname}::<H>, &document, args); }}"
                        );
                    }
                    // A window answers for what is in another too.
                    "getcomputedstyle" => {
                        let _ = writeln!(
                            s,
                            "    if let Some(v) = args.first() && let Some(realm) = elsewhere(ctx, v)? {{ return there(ctx, realm, {fname}::<H>, &JsValue::undefined(), args); }}"
                        );
                    }
                    _ => {}
                }
            }
            None if shape.makes => {}
            None => {
                let _ = writeln!(s, "    let _ = this;");
            }
        }
        s.push_str(&pre);
        let list = if args.is_empty() {
            String::new()
        } else {
            format!(", {args}")
        };
        let call = call.replace("{args}", &list);
        match shape.reach {
            Reach::Host => {
                let _ = writeln!(s, "    let r = with_host::<H, _>(ctx, |h| {call})?;");
            }
            Reach::Engine => {
                let _ = writeln!(
                    s,
                    "    let host = host_of::<H>(ctx)?;\n    let r = {call}?;"
                );
            }
        }
        let _ = writeln!(s, "    let r = {r};");
        if this_ty.is_some() && matches!(o.ret, Conv::FrozenArray(_)) {
            let _ = writeln!(s, "    let r = frozen(ctx, owner, {fname:?}, r)?;");
        }
        if shape.makes {
            s.push_str("    subclass(ctx, this, &r)?;\n");
        }
        if shape.settles {
            s.push_str("    settle::<H>(ctx)?;\n");
        }
        s.push_str("    Ok(r)\n}\n");
        Ok(s)
    }

    /// Native function(s) for an overload set; returns the text and the
    /// function's `length`. What gives a promise throws nothing: the promise says it
    /// (WebIDL, "creating an operation function").
    fn overload_set(
        &self,
        fname: &str,
        overloads: &[Overload],
        this_ty: Option<&str>,
        calls: &[String],
        shape: Shape,
    ) -> Result<(String, usize), String> {
        if !overloads.iter().all(|o| matches!(o.ret, Conv::Promise(_))) {
            return self.overloads(fname, overloads, this_ty, calls, shape);
        }
        let inner = format!("{fname}_begin");
        let (mut text, len) = self.overloads(&inner, overloads, this_ty, calls, shape)?;
        let _ = writeln!(
            text,
            "fn {fname}<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{\n    let done = {inner}::<H>(this, args, ctx);\n    or_reject(ctx, done)\n}}"
        );
        Ok((text, len))
    }

    /// The functions themselves. Overloads are told apart by argument count only.
    fn overloads(
        &self,
        fname: &str,
        overloads: &[Overload],
        this_ty: Option<&str>,
        calls: &[String],
        shape: Shape,
    ) -> Result<(String, usize), String> {
        let len = overloads.iter().map(|o| o.required).min().unwrap_or(0);
        if let ([o], [call]) = (overloads, calls) {
            let shape = Shape {
                guard: true,
                ..shape
            };
            return Ok((self.overload_fn(fname, o, this_ty, call, shape)?, len));
        }
        let shape = Shape {
            guard: false,
            ..shape
        };
        let ranges: Vec<(usize, usize)> = overloads
            .iter()
            .map(|o| (o.required, o.max_args.unwrap_or(usize::MAX)))
            .collect();
        for (x, a) in ranges.iter().enumerate() {
            for b in ranges.iter().skip(x + 1) {
                if a.0 <= b.1 && b.0 <= a.1 {
                    return Err("overloads share an argument count; overload resolution by type is not implemented".to_owned());
                }
            }
        }
        let mut order: Vec<usize> = (0..overloads.len()).collect();
        order.sort_by_key(|k| std::cmp::Reverse(ranges.get(*k).copied().unwrap_or_default()));
        let mut text = String::new();
        let mut dispatch = String::new();
        for k in order {
            let (Some(o), Some(call), Some((lo, _))) =
                (overloads.get(k), calls.get(k), ranges.get(k))
            else {
                continue;
            };
            let inner = format!("{fname}_o{k}");
            text.push_str(&self.overload_fn(&inner, o, this_ty, call, shape)?);
            // The one that takes most first: arguments beyond it are ignored.
            let _ = writeln!(
                dispatch,
                "    if args.len() >= {lo} {{ return {inner}::<H>(this, args, ctx); }}"
            );
        }
        let _ = writeln!(
            text,
            "fn {fname}<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{\n{dispatch}    Err(type_error(\"not enough arguments\"))\n}}"
        );
        Ok((text, len))
    }

    fn skip(&mut self, iface: &str, member: &str, why: &str) {
        self.unsupported.push(format!("{iface}.{member}: {why}"));
    }

    /// Declare a `ScriptHost` method that gets the context.
    fn engine_method(&mut self, name: &str, this_ty: Option<&str>, o: &Overload) -> String {
        let mut types = self.types();
        let mut sig = String::new();
        if let Some(t) = this_ty {
            let _ = write!(sig, ", this: rt::Handle<{t}>");
        }
        for (k, a) in o.args.iter().enumerate() {
            let mut ty = if Self::is_raw(&a.conv) {
                "JsValue".to_owned()
            } else {
                types.rust_type(&a.conv)
            };
            if a.variadic {
                ty = format!("::std::vec::Vec<{ty}>");
            } else if a.optional && a.default.is_none() && !Self::is_raw(&a.conv) {
                ty = format!("::std::option::Option<{ty}>");
            }
            let ident = value_ident(&snake_case(&a.name));
            let ident = if matches!(ident.as_str(), "ctx" | "host" | "this") {
                format!("a{k}")
            } else {
                ident
            };
            let _ = write!(sig, ", {ident}: {ty}");
        }
        let ret = if Self::is_raw(&o.ret) {
            "JsValue".to_owned()
        } else {
            types.rust_type(&o.ret)
        };
        let _ = writeln!(
            self.host_methods,
            "    fn {name}(ctx: &mut Context, host: &Rc<RefCell<Self>>{sig}) -> JsResult<{ret}>;"
        );
        let this = if this_ty.is_some() { ", this" } else { "" };
        format!("<H as ScriptHost>::{name}(ctx, &host{this}{{args}})")
    }

    fn attr_fns(
        &mut self,
        i: &InterfaceBinding,
        a: &AttrBinding,
        names: &(String, Option<String>),
        prefix: &str,
        target: &str,
    ) -> String {
        let ty = type_ident(&i.name);
        let this = (!a.is_static).then_some(ty.as_str());
        let this_arg = if a.is_static { "" } else { ", this" };
        let id = ident_part(&a.name);
        let mut text = String::new();
        if is_event_handler(a) {
            let _ = writeln!(
                self.install,
                "    def_handler::<H>(ctx, &{target}, {ty}::NAME, {:?}, {:?})?;",
                a.name,
                a.name.strip_prefix("on").unwrap_or(&a.name)
            );
            return text;
        }
        if let Some(m) = event_member(self.b, i, a) {
            let or = match &m.default {
                Some(IrDefault::Bool(b)) => format!("rt::ScriptValue::Boolean({b})"),
                Some(IrDefault::Int(n)) => format!("rt::ScriptValue::Number({n}_f64)"),
                Some(IrDefault::Float(n)) => format!("rt::ScriptValue::Number({n:?})"),
                Some(IrDefault::Str(s)) => {
                    format!("rt::ScriptValue::String(::std::string::String::from({s:?}))")
                }
                Some(IrDefault::Null) => "rt::ScriptValue::Null".to_owned(),
                _ => match &a.conv {
                    Conv::Integer { .. } | Conv::Float { .. } => {
                        "rt::ScriptValue::Number(0.0)".to_owned()
                    }
                    _ => "rt::ScriptValue::Undefined".to_owned(),
                },
            };
            let fname = format!("{prefix}_get_{id}");
            let _ = writeln!(
                text,
                "fn {fname}<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
{}
    let this = this_handle::<H, Event>(ctx, this, {ty}::NAME)?;
    let v = with_host::<H, _>(ctx, |h| h.event_member(this, {:?}))?;
    platform_value::<H>(ctx, v.unwrap_or_else(|| {or}))\n}}",
                away(&fname),
                a.name
            );
            let _ = writeln!(
                self.install,
                "    def_accessor(ctx, &{target}, {:?}, Some(native({fname}::<H>)), None)?;",
                a.name
            );
            return text;
        }
        let mirror = match a.reflect.as_ref().map(|r| (r, mirror(r, &a.conv))) {
            Some((_, Err(e))) => {
                self.skip(&i.name, &a.name, &e);
                return text;
            }
            Some((r, Ok(m))) => Some((r, m)),
            None => None,
        };
        if let Some((r, m)) = &mirror
            && !r.setter_only
        {
            let settable = !a.readonly;
            let _ = writeln!(
                self.install,
                "    def_mirror::<H>(ctx, &{target}, {ty}::NAME, {:?}, {:?}, {m}, {settable})?;",
                a.name, r.attribute
            );
            if let Some(to) = &a.flags.put_forwards {
                let _ = writeln!(
                    self.install,
                    "    def_forward(ctx, &{target}, {:?}, {to:?})?;",
                    a.name
                );
            }
            return text;
        }
        let getter = format!("{prefix}_get_{id}");
        let go = Overload {
            args: Vec::new(),
            ret: a.conv.clone(),
            required: 0,
            max_args: Some(0),
        };
        let mut shape = Shape::of(Reach::Host);
        let gcall = if a.flags.engine {
            shape.reach = Reach::Engine;
            self.engine_method(&getter, this, &go)
        } else {
            format!("<H as {ty}Host>::{}(h{this_arg}{{args}})", names.0)
        };
        let mut get_name = None;
        match self.overload_fn(&getter, &go, this, &gcall, shape) {
            Ok(t) => {
                text.push_str(&t);
                get_name = Some(getter);
            }
            Err(e) => self.skip(&i.name, &a.name, &format!("getter: {e}")),
        }
        let mut set = None;
        let setter = format!("{prefix}_set_{id}");
        if let Some((r, m)) = &mirror {
            set = Some(format!(
                "mirror_setter::<H>({ty}::NAME, {:?}, {m})",
                r.attribute
            ));
        } else if let Some(sn) = &names.1 {
            let so = Overload {
                args: vec![ArgBinding {
                    name: "value".to_owned(),
                    conv: a.conv.clone(),
                    optional: false,
                    variadic: false,
                    default: None,
                }],
                ret: Conv::Undefined,
                required: 1,
                max_args: Some(1),
            };
            let mut shape = Shape {
                guard: true,
                settles: true,
                ..Shape::of(Reach::Host)
            };
            let scall = if a.flags.engine {
                shape.reach = Reach::Engine;
                self.engine_method(&setter, this, &so)
            } else {
                format!("<H as {ty}Host>::{sn}(h{this_arg}{{args}})")
            };
            match self.overload_fn(&setter, &so, this, &scall, shape) {
                Ok(t) => {
                    text.push_str(&forgive(t, &a.conv));
                    set = Some(format!("native({setter}::<H>)"));
                }
                Err(e) => self.skip(&i.name, &a.name, &format!("setter: {e}")),
            }
        }
        if get_name.is_some() || set.is_some() {
            let g = get_name.map_or("None".to_owned(), |n| format!("Some(native({n}::<H>))"));
            let s = set.map_or("None".to_owned(), |n| format!("Some({n})"));
            let _ = writeln!(
                self.install,
                "    def_accessor(ctx, &{target}, {:?}, {g}, {s})?;",
                a.name
            );
            if a.stringifier {
                let _ = writeln!(
                    self.install,
                    "    def_method(ctx, &{target}, \"toString\", {prefix}_get_{id}::<H>, 0)?;"
                );
            }
            if let Some(to) = &a.flags.put_forwards {
                let _ = writeln!(
                    self.install,
                    "    def_forward(ctx, &{target}, {:?}, {to:?})?;",
                    a.name
                );
            } else if a.flags.replaceable {
                let _ = writeln!(
                    self.install,
                    "    def_replaceable(ctx, &{target}, {:?})?;",
                    a.name
                );
            }
        }
        text
    }

    /// The interface object, and what makes one of them.
    fn constructor(
        &mut self,
        i: &InterfaceBinding,
        names: &HostNames,
        prefix: &str,
        fns: &mut String,
    ) -> (String, usize) {
        let ty = type_ident(&i.name);
        if i.html_constructor {
            let fname = format!("{prefix}_construct");
            let _ = writeln!(
                fns,
                "fn {fname}<H: ScriptHost>(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{\n    must_be_new(this)?;\n    let host = host_of::<H>(ctx)?;\n    H::html_constructor(ctx, &host, this, {ty}::NAME)\n}}"
            );
            return (format!("{fname}::<H>"), 0);
        }
        if i.constructors.is_empty() {
            return ("illegal_constructor".to_owned(), 0);
        }
        let fname = format!("{prefix}_construct");
        if let Some(d) = event_init(self.b, i) {
            let _ = writeln!(
                fns,
                "fn {fname}<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
    must_be_new(this)?;
    let Some(kind) = args.first() else {{ return Err(type_error(\"not enough arguments\")); }};
    let kind = conv_string(kind, ctx, false)?;
    let init = {}::<H>(ctx, &args.get(1).cloned().unwrap_or_default())?;
    let mut members = ::std::vec::Vec::new();
    {}(init, &mut members);
    let (index, generation) = with_host::<H, _>(ctx, |h| h.new_event({ty}::NAME, kind, members))?;
    let made = wrap::<H, {ty}>(ctx, {ty}::NAME, rt::Handle::new(index, generation))?;
    subclass(ctx, this, &made)?;
    Ok(made)\n}}",
                dict_fn(&d.name),
                members_fn(&d.name)
            );
            return (format!("{fname}::<H>"), 1);
        }
        let mut shape = Shape {
            makes: true,
            ..Shape::of(Reach::Host)
        };
        let calls: Vec<String> = if i.engine_constructor {
            shape.reach = Reach::Engine;
            let all = i.constructors.iter().enumerate();
            all.map(|(k, o)| {
                let n = if k == 0 {
                    fname.clone()
                } else {
                    format!("{fname}_{k}")
                };
                self.engine_method(&n, None, o)
            })
            .collect()
        } else {
            let all = names.ctors.iter();
            all.map(|n| format!("<H as {ty}Host>::{n}(h{{args}})"))
                .collect()
        };
        match self.overload_set(&fname, &i.constructors, None, &calls, shape) {
            Ok((t, len)) => {
                fns.push_str(&t);
                (format!("{fname}::<H>"), len)
            }
            Err(e) => {
                self.skip(&i.name, "constructor", &e);
                ("illegal_constructor".to_owned(), 0)
            }
        }
    }

    /// A callback interface with constants has an object that holds them, and that is
    /// no constructor (WebIDL, "legacy callback interface object").
    fn callback_interface(&mut self, i: &InterfaceBinding) {
        if i.constants.is_empty() {
            return;
        }
        let var = format!("o_{}", ident_part(&i.name));
        let _ = writeln!(
            self.install,
            "    // {}\n    let {var} = make_function(ctx, {:?}, illegal_constructor, 0);\n    if let Some(o) = {var}.as_object() {{",
            i.name, i.name
        );
        for c in &i.constants {
            let _ = writeln!(
                self.install,
                "        def_const(ctx, &o, {:?}, {})?;",
                c.name,
                constant(&c.value)
            );
        }
        let _ = writeln!(
            self.install,
            "    }}\n    ctx.register_global_property(js_string!({:?}), {var}, Attribute::WRITABLE | Attribute::CONFIGURABLE)?;",
            i.name
        );
    }

    fn interface(&mut self, i: &InterfaceBinding, fns: &mut String) {
        let ty = type_ident(&i.name);
        let var = format!("o_{}", ident_part(&i.name));
        let prefix = ident_part(&i.name);
        let ns = i.kind == ContainerKind::Namespace;
        let names = host_names(i);
        let _ = writeln!(self.install, "    // {}", i.name);
        // The object that holds statics: the constructor, or the namespace.
        let holder = if ns {
            var.clone()
        } else {
            format!("{var}_ctor")
        };
        if ns {
            let _ = writeln!(
                self.install,
                "    let {var} = ObjectInitializer::new(ctx).build();"
            );
        } else if let Some(of) = &i.factory_of {
            let (native, len) = self.constructor(i, &names, &prefix, fns);
            let _ = writeln!(
                self.install,
                "    if let Some(of) = protos.get({of:?}).cloned() {{\n        let made = make_function_object(ctx, {:?}, {native}, {len}, &of)?;\n        ctx.register_global_property(js_string!({:?}), made, Attribute::WRITABLE | Attribute::CONFIGURABLE)?;\n    }}",
                i.name, i.name
            );
            return;
        } else {
            let (ctor_native, len) = self.constructor(i, &names, &prefix, fns);
            let parent = i
                .parent
                .as_ref()
                .map_or("None".to_owned(), |p| format!("protos.get({p:?}).cloned()"));
            let parent_ctor = i
                .parent
                .as_ref()
                .map_or("None".to_owned(), |p| format!("ctors.get({p:?}).cloned()"));
            let _ = writeln!(
                self.install,
                "    let {var} = make_proto(ctx, {:?}, {parent})?;\n    let {holder} = make_constructor(ctx, {:?}, {ctor_native}, {len}, &{var}, {parent_ctor})?;\n    protos.insert({ty}::NAME, {var}.clone());\n    ctors.insert({ty}::NAME, {holder}.clone());",
                i.name, i.name
            );
        }
        for c in &i.constants {
            let v = constant(&c.value);
            let _ = writeln!(
                self.install,
                "    def_const(ctx, &{holder}, {:?}, {v})?;",
                c.name
            );
            if !ns {
                let _ = writeln!(
                    self.install,
                    "    def_const(ctx, &{var}, {:?}, {v})?;",
                    c.name
                );
            }
        }
        let mut unscopable: BTreeSet<&str> = BTreeSet::new();
        for (a, n) in i.attributes.iter().zip(&names.attrs) {
            let target = if a.is_static { &holder } else { &var };
            let t = self.attr_fns(i, a, n, &prefix, target);
            fns.push_str(&t);
            if a.flags.unscopable {
                unscopable.insert(&a.name);
            }
        }
        if let Some(sn) = &names.stringifier {
            let fname = format!("{prefix}_to_string");
            let o = Overload {
                args: Vec::new(),
                ret: Conv::String {
                    kind: StringType::DOMString,
                    null_to_empty: false,
                },
                required: 0,
                max_args: Some(0),
            };
            let call = format!("<H as {ty}Host>::{sn}(h, this)");
            match self.overload_fn(&fname, &o, Some(&ty), &call, Shape::of(Reach::Host)) {
                Ok(t) => {
                    fns.push_str(&t);
                    let _ = writeln!(
                        self.install,
                        "    def_method(ctx, &{var}, \"toString\", {fname}::<H>, 0)?;"
                    );
                }
                Err(e) => self.skip(&i.name, "stringifier", &e),
            }
        }
        for (op, hn) in i.operations.iter().zip(&names.ops) {
            let shown = op.name.clone();
            if op.flags.default_json {
                let of: Vec<&str> = i
                    .attributes
                    .iter()
                    .filter(|a| !a.is_static)
                    .map(|a| a.name.as_str())
                    .collect();
                let _ = writeln!(self.install, "    def_json(ctx, &{var}, &{of:?})?;");
                continue;
            }
            let name = shown.clone().unwrap_or_else(|| special_name(op.special));
            let by_number = op
                .overloads
                .first()
                .and_then(|o| o.args.first())
                .is_some_and(|a| matches!(a.conv, Conv::Integer { .. }));
            let part = if op.special.is_some() && shown.is_none() {
                // An interface can have one by number and one by name.
                let which = if by_number { "indexed" } else { "named" };
                format!("{which}_{name}")
            } else if op.special.is_some() {
                format!("{}_{}", ident_part(&name), special_name(op.special))
            } else {
                ident_part(&name)
            };
            // One of the interface can be called as one of its objects is.
            let twice = op.is_static
                && i.operations
                    .iter()
                    .any(|o| !o.is_static && o.name == op.name);
            let part = if twice {
                format!("static_{part}")
            } else {
                part
            };
            let fname = format!("{prefix}_{part}");
            let this_arg = if op.is_static { "" } else { ", this" };
            let this_ty = (!op.is_static).then_some(ty.as_str());
            let mut shape = Shape {
                settles: true,
                ..Shape::of(Reach::Host)
            };
            let calls: Vec<String> = if op.flags.engine {
                shape.reach = Reach::Engine;
                op.overloads
                    .iter()
                    .enumerate()
                    .map(|(k, o)| {
                        let n = if k == 0 {
                            fname.clone()
                        } else {
                            format!("{fname}_{k}")
                        };
                        self.engine_method(&n, this_ty, o)
                    })
                    .collect()
            } else {
                hn.iter()
                    .map(|n| format!("<H as {ty}Host>::{n}(h{this_arg}{{args}})"))
                    .collect()
            };
            match self.overload_set(&fname, &op.overloads, this_ty, &calls, shape) {
                Ok((t, len)) => {
                    fns.push_str(&t);
                    self.special(i, op.special, &op.overloads, &fname);
                    let target = if op.is_static { &holder } else { &var };
                    if let Some(name) = shown {
                        let _ = writeln!(
                            self.install,
                            "    def_method(ctx, &{target}, {name:?}, {fname}::<H>, {len})?;"
                        );
                    }
                    if op.stringifier {
                        let _ = writeln!(
                            self.install,
                            "    def_method(ctx, &{target}, \"toString\", {fname}::<H>, 0)?;"
                        );
                    }
                    if op.flags.unscopable {
                        unscopable.extend(op.name.as_deref());
                    }
                }
                Err(e) => self.skip(&i.name, &name, &e),
            }
        }
        if !unscopable.is_empty() {
            let _ = writeln!(
                self.install,
                "    def_unscopables(ctx, &{var}, &{:?})?;",
                unscopable.iter().collect::<Vec<_>>()
            );
        }
        self.collection(i, &names, &prefix, &var, fns);
        if i.global.is_some() {
            if self.exotics.get(&i.name).is_some_and(|e| e.named.is_some()) {
                let _ = writeln!(
                    self.install,
                    "    def_global_names::<H>(ctx, &{var}, number)?;"
                );
            }
            let _ = writeln!(
                self.install,
                "    ctx.global_object().set_prototype(Some({var}.clone()));"
            );
        }
        if i.hidden {
            return;
        }
        let global = if ns { &var } else { &holder };
        let _ = writeln!(
            self.install,
            "    ctx.register_global_property(js_string!({:?}), {global}.clone(), Attribute::WRITABLE | Attribute::CONFIGURABLE)?;",
            i.name
        );
        for alias in aliases(i) {
            let _ = writeln!(
                self.install,
                "    ctx.register_global_property(js_string!({alias:?}), {global}.clone(), Attribute::WRITABLE | Attribute::CONFIGURABLE)?;"
            );
        }
    }

    /// Note the function behind a getter, setter or deleter.
    fn special(
        &mut self,
        i: &InterfaceBinding,
        special: Option<Special>,
        overloads: &[Overload],
        fname: &str,
    ) {
        let Some(special) = special else { return };
        let Some(first) = overloads.first().and_then(|o| o.args.first()) else {
            return;
        };
        let indexed = matches!(first.conv, Conv::Integer { .. });
        let nullable = overloads
            .first()
            .is_some_and(|o| matches!(o.ret, Conv::Nullable(_)));
        let ty = type_ident(&i.name);
        let prefix = ident_part(&i.name);
        let e = self.exotics.entry(i.name.clone()).or_default();
        let f = Some(format!("{fname}::<H>"));
        match (special, indexed) {
            (Special::Getter, true) => e.item = f,
            (Special::Setter, true) => e.set_item = f,
            (Special::Deleter, true) => {}
            (Special::Getter, false) => {
                e.named = f;
                e.names = Some(format!("{prefix}_names::<H>"));
                let _ = writeln!(
                    self.host_methods,
                    "    /// The supported property names of a `{ty}`{}.\n    fn {prefix}_supported_names(&mut self, this: rt::Handle<{ty}>) -> rt::HostResult<::std::vec::Vec<DOMString>>;",
                    if nullable {
                        ""
                    } else {
                        ", which also say what it has"
                    }
                );
            }
            (Special::Setter, false) => e.set_named = f,
            (Special::Deleter, false) => e.delete_named = f,
        }
    }

    fn collection(
        &mut self,
        i: &InterfaceBinding,
        names: &HostNames,
        prefix: &str,
        var: &str,
        fns: &mut String,
    ) {
        let length = i.attributes.iter().any(|a| a.name == "length");
        if length && let Some(e) = self.exotics.get_mut(&i.name) {
            e.length = Some(format!("{prefix}_get_length::<H>"));
        }
        let indexed = self.exotics.get(&i.name).is_some_and(|e| e.item.is_some());
        let Some(c) = &i.collection else {
            if indexed && length {
                let _ = writeln!(
                    self.install,
                    "    def_array_methods(ctx, &{var}, &[\"@@iterator\"])?;"
                );
            }
            return;
        };
        if c.kind == CollectionKind::AsyncIterable {
            // Whatever goes over it runs script, so the engine layer hands it all on.
            let ty = type_ident(&i.name);
            let away = away(&format!("{prefix}_iterate"));
            let _ = writeln!(
                self.host_methods,
                "    /// The asynchronous iterator over one, with the options given for it.\n    fn {prefix}_iterate(ctx: &mut Context, host: &Rc<RefCell<Self>>, this: rt::Handle<{ty}>, options: JsValue) -> JsResult<JsValue>;"
            );
            let _ = writeln!(
                fns,
                "fn {prefix}_iterate<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
{away}
    let this = this_handle::<H, {ty}>(ctx, this, {ty}::NAME)?;
    let host = host_of::<H>(ctx)?;
    <H as ScriptHost>::{prefix}_iterate(ctx, &host, this, args.first().cloned().unwrap_or_default())
}}"
            );
            // One function by two names.
            let _ = writeln!(
                self.install,
                "    def_method(ctx, &{var}, \"values\", {prefix}_iterate::<H>, 0)?;\n    let values = {var}.get(JsString::from(\"values\"), ctx)?;\n    def_hidden(ctx, &{var}, \"@@asyncIterator\", values)?;"
            );
            return;
        }
        if c.kind != CollectionKind::Iterable {
            self.skip(
                &i.name,
                "maplike/setlike",
                "collection bindings are not emitted",
            );
            return;
        }
        let Some(key) = &c.key else {
            if indexed && length {
                let _ = writeln!(
                    self.install,
                    "    def_array_methods(ctx, &{var}, &[\"@@iterator\", \"entries\", \"keys\", \"values\", \"forEach\"])?;"
                );
            } else {
                self.skip(
                    &i.name,
                    "iterable",
                    "a value iterable needs an indexed getter and a length",
                );
            }
            return;
        };
        let ty = type_ident(&i.name);
        let made = self
            .convert_out(key, "k", 0)
            .and_then(|k| Ok((k, self.convert_out(&c.value, "x", 0)?)));
        let away = away(&format!("{prefix}_pair"));
        let (k, v) = match made {
            Ok(m) => m,
            Err(e) => {
                self.skip(&i.name, "iterable", &e);
                return;
            }
        };
        let _ = writeln!(
            fns,
            "fn {prefix}_pair<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
{away}
    let this = this_handle::<H, {ty}>(ctx, this, {ty}::NAME)?;
    let at = args.first().and_then(JsValue::as_number).map_or(MAX_ITEMS, |at| at as u32);
    let Some((k, x)) = with_host::<H, _>(ctx, |h| <H as {ty}Host>::{}(h, this, at))? else {{ return Ok(JsValue::undefined()) }};
    let k = {k};
    let x = {v};
    Ok(JsValue::from(JsArray::from_iter([k, x], ctx)))
}}
fn {prefix}_entries<H: ScriptHost>(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
    walk(ctx, this, {prefix}_pair::<H>, None)
}}
fn {prefix}_keys<H: ScriptHost>(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
    walk(ctx, this, {prefix}_pair::<H>, Some(0))
}}
fn {prefix}_values<H: ScriptHost>(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
    walk(ctx, this, {prefix}_pair::<H>, Some(1))
}}
fn {prefix}_for_each<H: ScriptHost>(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {{
    for_each_pair(ctx, this, {prefix}_pair::<H>, args)
}}",
            names.entry
        );
        for (name, f, len) in [
            ("@@iterator", "entries", 0),
            ("entries", "entries", 0),
            ("keys", "keys", 0),
            ("values", "values", 0),
            ("forEach", "for_each", 1),
        ] {
            let _ = writeln!(
                self.install,
                "    def_method(ctx, &{var}, {name:?}, {prefix}_{f}::<H>, {len})?;"
            );
        }
    }

    /// The conversion of every dictionary that has one.
    fn dictionaries(&mut self) -> String {
        let mut out = String::new();
        for d in &self.b.dictionaries {
            if self.dictionary_ok(&d.name).is_err() {
                continue;
            }
            let ty = type_ident(&d.name);
            let mut claims = Claims::new();
            let parent = d.parent.as_ref().map(|_| claims.claim("parent".to_owned()));
            let idents: Vec<String> = d
                .members
                .iter()
                .map(|m| value_ident(&claims.claim(snake_case(&m.name))))
                .collect();
            let _ = writeln!(
                out,
                "#[allow(dead_code)]\nfn {}<H: ScriptHost>(ctx: &mut Context, v: &JsValue) -> JsResult<{ty}> {{\n    must_be_dictionary(v)?;",
                dict_fn(&d.name)
            );
            if let (Some(p), Some(field)) = (&d.parent, &parent) {
                let _ = writeln!(out, "    let p_{field} = {}::<H>(ctx, v)?;", dict_fn(p));
            }
            let mut order: Vec<usize> = (0..d.members.len()).collect();
            order.sort_by_key(|k| d.members.get(*k).map(|m| m.name.clone()));
            for k in order {
                let Some(m) = d.members.get(k) else { continue };
                let Ok(e) = self.convert_in(&m.conv, "(&m)") else {
                    continue;
                };
                let none = match (&m.default, m.required) {
                    (_, true) => format!(
                        "return Err(type_error(\"{}.{} is required\"))",
                        d.name, m.name
                    ),
                    (Some(dv), false) => self
                        .types()
                        .default_expr(&m.conv, dv)
                        .unwrap_or_else(|_| "return Err(type_error(\"no default\"))".to_owned()),
                    (None, false) => "None".to_owned(),
                };
                let some = if m.required || m.default.is_some() {
                    e
                } else {
                    format!("Some({e})")
                };
                let _ = writeln!(
                    out,
                    "    let m{k} = {{ let m = member(ctx, v, {:?})?; if m.is_undefined() {{ {none} }} else {{ {some} }} }};",
                    m.name
                );
            }
            let _ = writeln!(out, "    Ok({ty} {{");
            if let Some(field) = &parent {
                let _ = writeln!(out, "        {}: p_{field},", value_ident(field));
            }
            for (k, ident) in idents.iter().enumerate() {
                let _ = writeln!(out, "        {ident}: m{k},");
            }
            out.push_str("    })\n}\n");
            self.members(d, &idents, parent.as_deref(), &mut out);
        }
        out
    }

    /// What turns a dictionary that events are made from into names and values.
    fn members(
        &self,
        d: &DictionaryBinding,
        idents: &[String],
        parent: Option<&str>,
        out: &mut String,
    ) {
        let for_events = std::iter::once(d.name.as_str())
            .chain(d.conversion_order.iter().map(|m| m.owner.as_str()))
            .any(|n| n == "EventInit");
        if !for_events {
            return;
        }
        let _ = writeln!(
            out,
            "#[allow(dead_code)]\nfn {}(d: {}, out: &mut ::std::vec::Vec<(&'static str, rt::ScriptValue)>) {{",
            members_fn(&d.name),
            type_ident(&d.name)
        );
        if let (Some(p), Some(field)) = (&d.parent, parent) {
            let _ = writeln!(out, "    {}(d.{field}, out);", members_fn(p));
        }
        for (m, ident) in d.members.iter().zip(idents) {
            let given = m.required || m.default.is_some();
            if let Some(e) = to_script_value(&m.conv, "x") {
                let _ = if given {
                    writeln!(out, "    let x = d.{ident}; out.push(({:?}, {e}));", m.name)
                } else {
                    writeln!(
                        out,
                        "    if let Some(x) = d.{ident} {{ out.push(({:?}, {e})); }}",
                        m.name
                    )
                };
            } else {
                let _ = writeln!(out, "    let _ = d.{ident};");
            }
        }
        out.push_str("}\n");
    }

    /// The conversion of every union an argument, a member or an attribute has.
    fn unions(&mut self) -> String {
        let mut found: BTreeMap<String, UnionConv> = BTreeMap::new();
        for c in self.convs() {
            gather_unions(c, &mut |c, u| {
                found.insert(self.types().label(c), u.clone());
            });
        }
        let mut out = String::new();
        for (label, u) in &found {
            if self.union_ok(u).is_ok() {
                out.push_str(&self.union(label, u));
            }
        }
        out
    }

    fn union(&self, label: &str, u: &UnionConv) -> String {
        let mut types = self.types();
        let ty = types.rust_type(&Conv::Union(u.clone()));
        let variants = types.unions.get(&ty).cloned().unwrap_or_default();
        let made = |k: usize| -> Option<String> {
            let e = self.convert_in(u.members.get(k)?, "v").ok()?;
            Some(format!("Ok({ty}::{}({e}))", variants.get(k)?.0))
        };
        let mut s = String::new();
        let _ = writeln!(
            s,
            "#[allow(dead_code, unreachable_code)]\nfn {}<H: ScriptHost>(ctx: &mut Context, v: &JsValue) -> JsResult<{ty}> {{\n    let _ = &ctx;",
            union_fn(label)
        );
        let mut last = None;
        for step in &u.steps {
            let (cond, k) = match step {
                UnionStep::NullishToDictionaryOrNull => {
                    match u
                        .members
                        .iter()
                        .position(|m| matches!(m, Conv::Dictionary(_)))
                    {
                        Some(k) => ("v.is_null_or_undefined()".to_owned(), k),
                        None => continue,
                    }
                }
                UnionStep::PlatformObject(ks) => {
                    for k in ks {
                        if let (Some(Conv::Interface(n)), Some(e)) = (u.members.get(*k), made(*k)) {
                            let _ = writeln!(
                                s,
                                "    if handle_of::<H>(ctx, v, {}::NAME)?.is_some() {{ return {e}; }}",
                                type_ident(n)
                            );
                        }
                    }
                    continue;
                }
                UnionStep::CallbackFunction(ks) => match ks.first() {
                    Some(k) => (
                        "v.as_object().is_some_and(|o| o.is_callable())".to_owned(),
                        *k,
                    ),
                    None => continue,
                },
                UnionStep::SequenceLike(ks) => match ks.first() {
                    Some(k) => ("can_iterate(ctx, v)?".to_owned(), *k),
                    None => continue,
                },
                UnionStep::DictionaryLike(ks) => match ks.first() {
                    Some(k) => ("v.is_object()".to_owned(), *k),
                    None => continue,
                },
                UnionStep::Object(k) => ("v.is_object()".to_owned(), *k),
                UnionStep::Boolean(k) => {
                    last = last.or(Some(*k));
                    ("v.is_boolean()".to_owned(), *k)
                }
                UnionStep::Numeric(k) => {
                    last = Some(*k);
                    ("v.is_number()".to_owned(), *k)
                }
                UnionStep::String(k) => {
                    last = Some(*k);
                    continue;
                }
                UnionStep::Buffer(ks) => {
                    for k in ks {
                        if let (Some(Conv::Buffer { ty, .. }), Some(e)) =
                            (u.members.get(*k), made(*k))
                        {
                            let _ = writeln!(
                                s,
                                "    if is_bytes(v, {:?}) {{ return {e}; }}",
                                ty.name()
                            );
                        }
                    }
                    continue;
                }
                UnionStep::BigInt(_) | UnionStep::Symbol(_) => continue,
            };
            if let Some(e) = made(k) {
                let _ = writeln!(s, "    if {cond} {{ return {e}; }}");
            }
        }
        // A string takes what nothing else did, then a number, then a boolean.
        let string = u.steps.iter().find_map(|s| match s {
            UnionStep::String(k) => Some(*k),
            _ => None,
        });
        match string.or(last).and_then(made) {
            Some(e) => {
                let _ = writeln!(s, "    {e}");
            }
            None => {
                s.push_str("    Err(type_error(\"the value has none of the types asked for\"))\n")
            }
        }
        s.push_str("}\n");
        s
    }

    /// Every type that is converted somewhere.
    fn convs(&self) -> Vec<&'a Conv> {
        let mut out: Vec<&'a Conv> = Vec::new();
        for i in &self.b.interfaces {
            out.extend(i.attributes.iter().map(|a| &a.conv));
            let ops = i.operations.iter().flat_map(|o| &o.overloads);
            for o in ops.chain(&i.constructors) {
                out.extend(o.args.iter().map(|a| &a.conv));
            }
        }
        for d in &self.b.dictionaries {
            out.extend(d.members.iter().map(|m| &m.conv));
        }
        out
    }

    /// What each interface with indexed or named properties does with them.
    fn exotic_table(&mut self) {
        for i in &self.b.interfaces {
            if let Some(e) = self.exotics.get_mut(&i.name) {
                let has = |n: &str| i.ext_attrs.iter().any(|a| a.name == n);
                e.overrides = has("LegacyOverrideBuiltIns");
                e.unlisted = has("LegacyUnenumerableNamedProperties");
            }
        }
        self.w("");
        self.w("/// The indexed and named properties of the interface at `at` in `INTERFACES`.");
        self.w("#[allow(dead_code)]");
        self.w("fn exotic_of<H: ScriptHost>(at: u32) -> Option<Exotic> {");
        self.w("    let name = INTERFACES.get(usize::try_from(at).ok()?)?.name;");
        self.w("    Some(match name {");
        for i in &self.b.interfaces {
            let mut chain = vec![&i.name];
            chain.extend(&i.ancestors);
            let own: Vec<&Exotic> = chain.iter().filter_map(|n| self.exotics.get(*n)).collect();
            if own.is_empty() {
                continue;
            }
            let pick = |f: fn(&Exotic) -> &Option<String>| {
                own.iter()
                    .find_map(|e| f(e).clone())
                    .map_or("None".to_owned(), |n| format!("Some({n})"))
            };
            let line = format!(
                "        {:?} => Exotic {{ length: {}, item: {}, set_item: {}, named: {}, set_named: {}, delete_named: {}, names: {}, overrides: {}, unlisted: {} }},",
                i.name,
                pick(|e| &e.length),
                pick(|e| &e.item),
                pick(|e| &e.set_item),
                pick(|e| &e.named),
                pick(|e| &e.set_named),
                pick(|e| &e.delete_named),
                pick(|e| &e.names),
                own.iter().any(|e| e.overrides),
                own.iter().any(|e| e.unlisted),
            );
            self.w(&line);
        }
        self.w("        _ => return None,");
        self.w("    })");
        self.w("}");
        let named: Vec<String> = self
            .exotics
            .iter()
            .filter(|(_, e)| e.names.is_some())
            .map(|(n, _)| n.clone())
            .collect();
        for n in named {
            let (ty, prefix) = (type_ident(&n), ident_part(&n));
            self.w(&format!(
                "fn {prefix}_names<H: ScriptHost>(ctx: &mut Context, this: &JsValue) -> JsResult<::std::vec::Vec<DOMString>> {{\n    if let Some(realm) = elsewhere(ctx, this)? {{\n        let was = ctx.enter_realm(realm);\n        let out = {prefix}_names::<H>(ctx, this);\n        ctx.enter_realm(was);\n        return out;\n    }}\n    let this = this_handle::<H, {ty}>(ctx, this, {ty}::NAME)?;\n    with_host::<H, _>(ctx, |h| h.{prefix}_supported_names(this))\n}}"
            ));
        }
    }

    /// The prelude, without the parts for interfaces that are not here.
    fn prelude(&mut self) {
        let (element, tokens, events) = (
            self.iface_known("Element"),
            self.iface_known("Element") && self.iface_known("DOMTokenList"),
            self.iface_known("EventTarget"),
        );
        let mut on = true;
        for line in PRELUDE.lines() {
            match line {
                "@@EL" => on = element,
                "@@EV" => on = events,
                "@@/EL" | "@@/EV" => on = true,
                "@@TOK" if on && tokens => self.out.push_str(READ_TOKENS),
                "@@TOK" => {}
                _ if on => self.w(line),
                _ => {}
            }
        }
    }

    fn script_host(&mut self, ifaces: &[&InterfaceBinding]) {
        let mut supers: Vec<String> = ifaces
            .iter()
            .map(|i| format!("{}Host", type_ident(&i.name)))
            .collect();
        supers.push("Sized".to_owned());
        supers.push("'static".to_owned());
        self.w("/// Everything the glue needs from the embedder: all the host traits, what");
        self.w("/// runs script, and the questions a handle cannot answer for itself.");
        self.w(&format!("pub trait ScriptHost: {} {{", supers.join(" + ")));
        self.out.push_str(HOST_QUESTIONS);
        if self.iface_known("Element") {
            self.out.push_str(REFLECTING);
        }
        if self.iface_known("Element") && self.iface_known("DOMTokenList") {
            self.w("    /// The token list that is the content attribute `name` of `this`.");
            self.w("    fn reflected_tokens(&mut self, this: rt::Handle<Element>, name: &'static str) -> rt::HostResult<rt::Handle<DOMTokenList>>;");
        }
        if self.iface_known("EventTarget") {
            if self.iface_known("Event") {
                self.w(
                    "    /// Make an event of this interface, with the members of its dictionary.",
                );
                self.w("    fn new_event(&mut self, interface: &'static str, kind: DOMString, members: ::std::vec::Vec<(&'static str, rt::ScriptValue)>) -> rt::HostResult<(u32, NonZeroU32)>;");
                self.w("    /// One of those members, if it was given.");
                self.w("    fn event_member(&mut self, this: rt::Handle<Event>, name: &'static str) -> rt::HostResult<Option<rt::ScriptValue>>;");
            }
            self.w("    /// The event handler of `this` for events of type `event`.");
            self.w("    fn event_handler(ctx: &mut Context, host: &Rc<RefCell<Self>>, this: rt::Handle<EventTarget>, event: &'static str) -> JsResult<JsValue>;");
            self.w("    fn set_event_handler(&mut self, this: rt::Handle<EventTarget>, event: &'static str, handler: Option<u64>) -> rt::HostResult<()>;");
        }
        let methods = std::mem::take(&mut self.host_methods);
        self.out.push_str(&methods);
        self.w("}");
    }

    fn run(mut self) -> String {
        let b = self.b;
        let mut ifaces: Vec<&InterfaceBinding> = b
            .interfaces
            .iter()
            .filter(|i| i.kind != ContainerKind::CallbackInterface)
            .collect();
        // Parents before children so `install` can look a prototype up, and what makes
        // others last.
        ifaces.sort_by_key(|i| (i.factory_of.is_some(), i.ancestors.len(), i.name.clone()));
        let mut fns = String::new();
        for i in &ifaces {
            self.interface(i, &mut fns);
        }

        let filters = b.interfaces.iter();
        for i in filters.filter(|i| i.kind == ContainerKind::CallbackInterface) {
            self.callback_interface(i);
        }

        self.w("// @generated by px-bindings (emitter `boa-glue`). Do not edit.");
        self.w("//");
        self.w("// Boa glue for the host traits in `host.rs`. Compile against");
        self.w("// `boa_engine =0.22.0` (ADR 040) as a sibling module of `host`.");
        self.w("");
        self.w("use super::host::*;");
        self.prelude();
        self.w("");
        self.w("/// Each interface with its inheritance chain, itself first.");
        self.w("pub static INTERFACES: &[Interface] = &[");
        for i in &ifaces {
            let mut chain = vec![i.name.clone()];
            chain.extend(i.ancestors.iter().cloned());
            let list: Vec<String> = chain.iter().map(|a| format!("{a:?}")).collect();
            self.w(&format!(
                "    Interface {{ name: {:?}, chain: &[{}] }},",
                i.name,
                list.join(", ")
            ));
        }
        self.w("];");
        self.w("");
        self.w("/// Members that have no binding, with the reason. Empty means complete.");
        self.w("pub static UNSUPPORTED: &[&str] = &[");
        for u in std::mem::take(&mut self.unsupported) {
            self.w(&format!("    {u:?},"));
        }
        self.w("];");
        self.w("");
        self.script_host(&ifaces);
        self.exotic_table();
        self.w("");
        let dictionaries = self.dictionaries();
        self.out.push_str(&dictionaries);
        let unions = self.unions();
        self.out.push_str(&unions);
        self.out.push_str(&fns);
        self.w("");
        self.w("/// Create the prototypes, constructors, namespaces and globals.");
        self.w("pub fn install<H: ScriptHost>(ctx: &mut Context, host: Rc<RefCell<H>>) -> JsResult<()> {");
        self.w("    ctx.insert_data(HostSlot(host.clone()));");
        self.w("    let number = next_number();");
        self.w("    let mut protos: BTreeMap<&'static str, JsObject> = BTreeMap::new();");
        self.w("    let mut ctors: BTreeMap<&'static str, JsObject> = BTreeMap::new();");
        self.w("    let exception = make_exception(ctx)?;");
        let ins = std::mem::take(&mut self.install);
        self.out.push_str(&ins);
        self.w("    let _ = &ctors;");
        self.w("    let glue = Glue::new(ctx, number, protos, exception)?;");
        self.w("    let glue = Rc::new(glue);");
        self.w("    ALL.with_borrow_mut(|all| all.push(Near { glue: glue.clone(), host }));");
        self.w("    ctx.insert_data(glue);");
        self.w("    Ok(())");
        self.w("}");
        self.out
    }
}

/// The members that make a node, or an event, one of their own document.
const TAKES: &[&str] = &[
    "adoptnode",
    "after",
    "append",
    "appendchild",
    "before",
    "dispatchevent",
    "insertadjacentelement",
    "insertbefore",
    "insertnode",
    "prepend",
    "replacechild",
    "replacechildren",
    "replacewith",
    "surroundcontents",
];

/// The member's own name in that of its function.
fn ident_of(fname: &str) -> &str {
    fname.split('_').nth(1).unwrap_or(fname)
}

/// The line that has a member run where the object is from that it is called on.
fn away(fname: &str) -> String {
    let interface = fname.split('_').next().unwrap_or(fname);
    format!(
        "    if let Some(realm) = elsewhere_on::<H>(ctx, this, {interface:?})? {{ return there(ctx, realm, {fname}::<H>, this, args); }}"
    )
}

/// How a native function is put together.
#[derive(Clone, Copy)]
struct Shape {
    reach: Reach,
    /// It throws when it gets fewer arguments than it needs.
    guard: bool,
    /// What it changes the host may have to see to.
    settles: bool,
    /// It is a constructor.
    makes: bool,
}

impl Shape {
    fn of(reach: Reach) -> Shape {
        Shape {
            reach,
            guard: false,
            settles: false,
            makes: false,
        }
    }
}

/// The `Mirror` for an attribute that reflects a content attribute.
fn mirror(r: &Reflect, c: &Conv) -> Expr {
    let or = |d: f64| r.default.unwrap_or(d);
    let positive = matches!(
        r.rule,
        ReflectRule::Positive | ReflectRule::PositiveWithFallback
    );
    let fall_back = r.rule == ReflectRule::PositiveWithFallback;
    let (lo, hi) = r.range.unwrap_or((0.0, 0.0));
    Ok(match (c, r.rule) {
        (Conv::Boolean, _) => "Mirror::Flag".to_owned(),
        (Conv::String { .. }, ReflectRule::Url) => "Mirror::Address".to_owned(),
        (Conv::String { null_to_empty, .. }, _) => {
            format!("Mirror::Text {{ null_to_empty: {null_to_empty} }}")
        }
        (Conv::Nullable(inner), ReflectRule::Plain) if matches!(**inner, Conv::String { .. }) => {
            "Mirror::Nullable".to_owned()
        }
        (Conv::Integer { signed: true, .. }, ReflectRule::NonNegative) => {
            format!("Mirror::Long {{ or: {}, least: 0 }}", or(-1.0))
        }
        (Conv::Integer { signed: true, .. }, _) => {
            format!("Mirror::Long {{ or: {}, least: i32::MIN }}", or(0.0))
        }
        (Conv::Integer { signed: false, .. }, _) => format!(
            "Mirror::Ulong {{ or: {}, positive: {positive}, fall_back: {fall_back}, range: ({lo}, {hi}) }}",
            or(f64::from(u8::from(positive)))
        ),
        (Conv::Float { .. }, _) => {
            format!(
                "Mirror::Double {{ or: {:?}, positive: {positive} }}",
                or(0.0)
            )
        }
        (Conv::Interface(n), _) if n == "DOMTokenList" => "Mirror::Tokens".to_owned(),
        _ => return Err(format!("no way to mirror {}", kind_of(c))),
    })
}

/// Expression of the `rt::ScriptValue` for a member of an event's dictionary.
fn to_script_value(c: &Conv, x: &str) -> Option<String> {
    Some(match c {
        Conv::Any => x.to_owned(),
        Conv::Boolean => format!("rt::ScriptValue::Boolean({x})"),
        Conv::Integer { .. } | Conv::Float { .. } => {
            format!("rt::ScriptValue::Number({x} as f64)")
        }
        Conv::String { .. } => format!("rt::ScriptValue::String({x})"),
        Conv::Object => format!("rt::ScriptValue::Object({x})"),
        Conv::Interface(n) => format!(
            "rt::ScriptValue::Platform({x}.index(), {x}.generation(), {}::NAME)",
            type_ident(n)
        ),
        Conv::Nullable(inner) => {
            let e = to_script_value(inner, "y")?;
            format!("match {x} {{ None => rt::ScriptValue::Null, Some(y) => {e} }}")
        }
        _ => return None,
    })
}

fn special_name(s: Option<Special>) -> String {
    match s {
        Some(Special::Getter) => "getter",
        Some(Special::Setter) => "setter",
        Some(Special::Deleter) => "deleter",
        None => "anonymous",
    }
    .to_owned()
}

/// A constant as a script value.
fn constant(c: &IrConst) -> String {
    match c {
        IrConst::Bool(b) => format!("JsValue::from({b})"),
        IrConst::Int(n) => format!("JsValue::from({n}_f64)"),
        IrConst::Float(f) => format!("JsValue::from({f:?}_f64)"),
        IrConst::Infinity => "JsValue::from(f64::INFINITY)".to_owned(),
        IrConst::NegInfinity => "JsValue::from(f64::NEG_INFINITY)".to_owned(),
        IrConst::NaN => "JsValue::from(f64::NAN)".to_owned(),
    }
}

/// `[LegacyWindowAlias]`.
fn aliases(i: &InterfaceBinding) -> Vec<String> {
    use crate::ast::ExtAttrValue as V;
    match crate::ast::find_ext(&i.ext_attrs, "LegacyWindowAlias").map(|a| &a.value) {
        Some(V::Ident(s)) => vec![s.clone()],
        Some(V::IdentList(l)) => l.clone(),
        _ => Vec::new(),
    }
}

/// What reads one of the words of an enumeration, before and after the string.
fn enum_or_error(name: &str) -> [String; 2] {
    [
        format!("{}::from_idl_str(", type_ident(name)),
        format!(").ok_or_else(|| type_error(\"not a valid {name} value\"))?"),
    ]
}

/// An attribute that is set to a word its enumeration does not have stays as it is
/// (WebIDL, "attribute setter").
fn forgive(setter: String, conv: &Conv) -> String {
    let Conv::Enum(name) = conv else {
        return setter;
    };
    let [before, after] = enum_or_error(name);
    setter
        .replacen(&before, &format!("match {before}"), 1)
        .replacen(
            &after,
            ") { Some(v) => v, None => return Ok(JsValue::undefined()) }",
            1,
        )
}

fn dict_fn(n: &str) -> String {
    format!("dict_{}", ident_part(n))
}

fn members_fn(n: &str) -> String {
    format!("members_{}", ident_part(n))
}

fn union_fn(label: &str) -> String {
    format!("union_{}", ident_part(label))
}

/// Whether a type has the dictionary `n` in it.
fn mentions(c: &Conv, n: &str) -> bool {
    match c {
        Conv::Dictionary(d) => d == n,
        Conv::Nullable(i) | Conv::Sequence(i) | Conv::FrozenArray(i) => mentions(i, n),
        Conv::Record { value, .. } => mentions(value, n),
        Conv::Union(u) => u.members.iter().any(|m| mentions(m, n)),
        _ => false,
    }
}

/// Every union in `c`, itself included.
fn gather_unions(c: &Conv, found: &mut dyn FnMut(&Conv, &UnionConv)) {
    match c {
        Conv::Nullable(i) | Conv::Sequence(i) | Conv::FrozenArray(i) => gather_unions(i, found),
        Conv::Record { value, .. } => gather_unions(value, found),
        Conv::Union(u) => {
            found(c, u);
            for m in &u.members {
                gather_unions(m, found);
            }
        }
        _ => {}
    }
}

fn ident_part(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .to_ascii_lowercase()
}

fn kind_of(c: &Conv) -> &'static str {
    match c {
        Conv::Any => "any",
        Conv::Undefined => "undefined",
        Conv::Boolean => "boolean",
        Conv::Integer { .. } => "integer",
        Conv::BigInt => "bigint",
        Conv::Float { .. } => "float",
        Conv::String { .. } => "string",
        Conv::Object => "object",
        Conv::Symbol => "symbol",
        Conv::Buffer { .. } => "buffer source",
        Conv::Interface(_) => "interface",
        Conv::CallbackInterface(_) => "callback interface",
        Conv::CallbackFunction(_) => "callback function",
        Conv::Dictionary(_) => "dictionary",
        Conv::Enum(_) => "enum",
        Conv::Nullable(_) => "nullable",
        Conv::Sequence(_) => "sequence",
        Conv::AsyncSequence(_) => "async sequence",
        Conv::FrozenArray(_) => "FrozenArray",
        Conv::ObservableArray(_) => "ObservableArray",
        Conv::Record { .. } => "record",
        Conv::Promise(_) => "Promise",
        Conv::Union(_) => "union",
    }
}

/// The part of `ScriptHost` that does not depend on the interfaces.
const HOST_QUESTIONS: &str = r#"    /// The most derived interface of the object `index`/`generation`, when it
    /// is more specific than the static type of the place it was returned
    /// from (a `Node` that is an `Element`). It must name `static_interface`
    /// or a descendant; anything else is a `TypeError`.
    fn dynamic_interface(&mut self, static_interface: &'static str, index: u32, generation: u32) -> Option<&'static str> {
        let _ = (static_interface, index, generation);
        None
    }
    /// The handle that is the global object, and its interface.
    fn global(&mut self) -> Option<(u32, NonZeroU32, &'static str)> {
        None
    }
    /// Whether the script object of this handle is to stay as long as the page
    /// does, with what script puts on it. One that does not is forgotten once
    /// script has let it go, and [`ScriptHost::let_go`] says so.
    fn lasts(&mut self, index: u32, generation: u32) -> bool {
        let _ = (index, generation);
        true
    }
    /// Script holds the object of this handle no longer, and never will again.
    fn let_go(&mut self, index: u32, generation: u32) {
        let _ = (index, generation);
    }
    /// Name every script value the host still holds, by the number it was given.
    fn held(&self, held: &mut dyn FnMut(u64)) {
        let _ = held;
    }
    /// The number of the glue ([`number`]) whose global object stands for this window.
    fn stands_for(&self, index: u32, generation: u32) -> Option<u32> {
        let _ = (index, generation);
        None
    }
    /// The number of the glue of the page in this window, if it is the scripts of that page
    /// that ask, where those of the glue numbered `by` run.
    fn is_of_who_asks(&self, by: u32, index: u32, generation: u32) -> Option<u32> {
        let _ = (by, index, generation);
        None
    }
    /// Where another page has the window of this one that is not to be told from it: the
    /// number of that page's glue, and its handle there.
    fn seen_from(&self) -> Option<(u32, u32, NonZeroU32)> {
        None
    }
    /// [`ScriptHost::stands_for`], for somebody who looks into it now.
    fn look_into(&mut self, index: u32, generation: u32) -> Option<u32> {
        self.stands_for(index, generation)
    }
    /// The window of a frame that is in the page in this window, by its number or its name,
    /// with the interface it has, as far as that is to be known.
    fn frame_there(&mut self, index: u32, generation: u32, at: Result<u32, String>) -> Option<(u32, NonZeroU32, &'static str)> {
        let _ = (index, generation, at);
        None
    }
    /// A node or an event of another host becomes one of this one, or is copied.
    fn take_in(ctx: &mut Context, from: (&Rc<RefCell<Self>>, &Glue), to: &Rc<RefCell<Self>>, which: (u32, NonZeroU32), copy: bool) -> JsResult<(u32, NonZeroU32)> {
        let _ = (ctx, from, to, which, copy);
        Err(type_error("it is of another page"))
    }
    /// An observer of this host is asked about something of the host with that number, or,
    /// with none given, to let go of all it watches.
    fn watch_there(ctx: &mut Context, host: &Rc<RefCell<Self>>, observer: (u32, NonZeroU32), interface: &'static str, member: &'static str, there: Option<u32>, args: &[JsValue]) -> JsResult<()> {
        let _ = (ctx, host, observer, interface, member, there, args);
        Ok(())
    }
    /// Whether what was just done leaves something for [`ScriptHost::settle`].
    fn unsettled(&self) -> bool {
        false
    }
    /// Do what has to happen before the script that made a change goes on, with
    /// the host free to be called again.
    fn settle(ctx: &mut Context, host: &Rc<RefCell<Self>>) -> JsResult<()> {
        let _ = (ctx, host);
        Ok(())
    }
    /// `new X()` for an interface with `[HTMLConstructor]`.
    fn html_constructor(ctx: &mut Context, host: &Rc<RefCell<Self>>, new_target: &JsValue, interface: &'static str) -> JsResult<JsValue> {
        let _ = (ctx, host, new_target, interface);
        Err(type_error("illegal constructor"))
    }
"#;

/// The arm of `def_mirror` for a token list.
const READ_TOKENS: &str = r#"            Mirror::Tokens => {
                let list = with_host::<H, _>(ctx, |h| h.reflected_tokens(this, attribute))?;
                wrap::<H, _>(ctx, DOMTokenList::NAME, list)
            }
"#;

/// The part of it that reflecting attributes need.
const REFLECTING: &str = r#"    /// The value of the content attribute `name`, in no namespace.
    fn reflected(&mut self, this: rt::Handle<Element>, name: &'static str) -> rt::HostResult<Option<DOMString>>;
    /// The same, resolved as an address: the text itself when it is none, empty
    /// when there is no such attribute.
    fn reflected_url(&mut self, this: rt::Handle<Element>, name: &'static str) -> rt::HostResult<DOMString>;
    /// Set it, or take it away.
    fn reflect(&mut self, this: rt::Handle<Element>, name: &'static str, value: Option<DOMString>) -> rt::HostResult<()>;
"#;

const PRELUDE: &str = include_str!("boa_prelude.txt");
