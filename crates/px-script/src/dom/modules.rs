//! Module scripts (HTML, "module script"; ECMAScript, "HostLoadImportedModule").
//!
//! A script waits for everything that it imports, so the whole graph is here before the
//! engine is asked to do anything with it, and what the engine asks for is answered at
//! once. What a module imports is found by having the engine load it with nothing to be
//! had: it asks for each.
//!
//! `import()` may ask for what is not here. The engine can only be answered at once then
//! too, and is given a module in its place whose only export is `then`. What `import()`
//! promises is resolved with it, so by the rules of promises it is asked when it is ready,
//! and it answers with the module that was meant.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::job::NativeAsyncJob;
use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer, SyntheticModuleInitializer};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsPromise;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::PropertyKey;
use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsResult, JsString, JsValue, Module, Source, js_string,
};
use px_dom::NodeId;

use super::{Ask, Page, boa};
use crate::runtime::{self, Shared};

/// The most modules of a page.
const MAX_MODULES: usize = 4096;

/// What a module is asked for by: two that are the same are one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    address: String,
    json: bool,
}

/// What its script's element says about how to get it, which holds for all that it
/// imports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct How {
    pub nonce: Option<String>,
    /// With cookies, also to other sites (`crossorigin=use-credentials`).
    pub cookies: bool,
    /// It was in the markup, or is imported by one that was.
    pub parsed: bool,
}

/// A module to be fetched ([`Ask::Module`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub address: String,
    /// It is to be JSON and not a script.
    pub json: bool,
    pub how: How,
    /// What it has to add up to; empty for anything.
    pub integrity: String,
}

enum Entry {
    Coming(How),
    Here {
        module: Module,
        /// Where it is, which may be elsewhere than where it was asked for.
        address: String,
        how: How,
        imports: Vec<Result<Name, JsError>>,
    },
    /// It cannot be had, or is no module.
    Bad(Why),
}

/// Why there is no module.
#[derive(Clone)]
struct Why {
    error: JsError,
    /// It could not be fetched. Otherwise there is something wrong in the page.
    missing: bool,
}

impl From<JsError> for Why {
    fn from(error: JsError) -> Why {
        Why {
            error,
            missing: false,
        }
    }
}

/// A script of the page that is a module.
struct Root {
    start: Start,
}

enum Start {
    Named(Name),
    /// It is in the page itself.
    Here {
        module: Module,
        imports: Vec<Result<Name, JsError>>,
    },
    Bad(Why),
}

/// What stands in the place of a module that `import()` asked for before it was here.
struct Late {
    name: Name,
    stand_in: Module,
    /// Who waits for it: what to call when it is there, and when it will not be.
    waiting: Vec<(JsObject, JsObject)>,
    /// What came of it.
    done: Option<Result<JsValue, JsValue>>,
    started: bool,
}

/// `<script type=importmap>`.
#[derive(Default)]
struct Map {
    imports: Imports,
    scopes: BTreeMap<String, Imports>,
}

/// `None` where the map says that there is none.
type Imports = BTreeMap<String, Option<String>>;

#[derive(Default)]
pub(crate) struct Modules {
    entries: RefCell<HashMap<Name, Entry>>,
    roots: RefCell<Vec<Root>>,
    late: RefCell<Vec<Late>>,
    map: RefCell<Map>,
    /// The engine is asked which modules one imports, and these are they.
    finding: RefCell<Option<Vec<Result<Name, JsError>>>>,
    /// The engine loads a graph that is here. Its jobs are run by whoever asked.
    direct: Cell<bool>,
    jobs: RefCell<Vec<NativeAsyncJob>>,
}

/// How far a graph is.
enum State {
    Coming,
    Here,
    Bad(Why),
}

fn type_error(said: String) -> JsError {
    JsNativeError::typ().with_message(said).into()
}

impl Modules {
    /// Whether the engine is only asked what there is to import.
    pub fn is_finding(&self) -> bool {
        self.finding.try_borrow().map_or(true, |f| f.is_some())
    }

    /// Let go of everything.
    pub fn discard(&self) {
        self.entries.take();
        self.roots.take();
        self.late.take();
        self.jobs.take();
    }

    /// Take a job of the engine's that is to be run now, by whoever has the engine load
    /// something. Any other is handed back.
    pub fn take_job(&self, job: NativeAsyncJob) -> Option<NativeAsyncJob> {
        if self.direct.get() {
            self.jobs.borrow_mut().push(job);
            return None;
        }
        Some(job)
    }

    /// Whether all is here that these import.
    fn state_of(&self, imports: &[Result<Name, JsError>]) -> State {
        let entries = self.entries.borrow();
        let mut seen = HashSet::new();
        let mut next: Vec<&Result<Name, JsError>> = imports.iter().rev().collect();
        let mut coming = false;
        while let Some(import) = next.pop() {
            let name = match import {
                Ok(name) => name,
                Err(e) => return State::Bad(e.clone().into()),
            };
            if !seen.insert(name) {
                continue;
            }
            match entries.get(name) {
                None | Some(Entry::Coming(_)) => coming = true,
                Some(Entry::Bad(e)) => return State::Bad(e.clone()),
                Some(Entry::Here { imports, .. }) => next.extend(imports.iter().rev()),
            }
        }
        if coming { State::Coming } else { State::Here }
    }

    fn state_of_root(&self, id: u32) -> State {
        let roots = self.roots.borrow();
        match roots.get(id as usize).map(|r| &r.start) {
            None => State::Bad(type_error("there is no such script".into()).into()),
            Some(Start::Bad(e)) => State::Bad(e.clone()),
            Some(Start::Named(name)) => self.state_of(&[Ok(name.clone())]),
            Some(Start::Here { imports, .. }) => self.state_of(imports),
        }
    }

    fn module(&self, name: &Name) -> Option<Module> {
        match self.entries.borrow().get(name)? {
            Entry::Here { module, .. } => Some(module.clone()),
            _ => None,
        }
    }

    /// Which module a name is for, to one at `base` (HTML, "resolve a module specifier").
    fn resolve(&self, said: &str, base: &url::Url) -> Result<String, JsError> {
        let relative = ["/", "./", "../"].iter().any(|s| said.starts_with(s));
        let url = if relative {
            base.join(said).ok()
        } else {
            url::Url::parse(said).ok()
        };
        let known = url.as_ref().map_or(said, url::Url::as_str);
        let map = self.map.borrow();
        let base = base.as_str();
        let within = |scope: &str| scope == base || scope.ends_with('/') && base.starts_with(scope);
        let scopes = map.scopes.iter().rev().filter(|(s, _)| within(s));
        for imports in scopes.map(|(_, i)| i).chain([&map.imports]) {
            if let Some(found) = find(imports, known, url.as_ref()) {
                return found
                    .ok_or_else(|| type_error(format!("the page's import map blocks '{said}'")));
            }
        }
        url.map(String::from).ok_or_else(|| {
            type_error(format!(
                "'{said}' is not the address of a module, and no import map has it"
            ))
        })
    }
}

/// Look a name up in one list of a map. `Some(None)` when it is there and leads nowhere.
fn find(imports: &Imports, name: &str, url: Option<&url::Url>) -> Option<Option<String>> {
    if let Some(to) = imports.get(name) {
        return Some(to.clone());
    }
    // An address of another kind than the web's is not taken apart.
    if url.is_some_and(|u| !matches!(u.scheme(), "http" | "https" | "file")) {
        return None;
    }
    let (key, to) = imports
        .iter()
        .rev()
        .find(|(k, _)| k.ends_with('/') && name.starts_with(k.as_str()))?;
    let found = to.as_ref().and_then(|to| {
        let whole = url::Url::parse(to)
            .ok()?
            .join(name.get(key.len()..)?)
            .ok()?;
        // Not out of where it leads.
        whole.as_str().starts_with(to).then(|| whole.into())
    });
    Some(found)
}

fn shared_of(page: &Rc<RefCell<Page>>) -> JsResult<Rc<Shared>> {
    let shared = page.borrow().shared.upgrade();
    shared.ok_or_else(|| type_error("the page is gone".into()))
}

fn base_of(page: &Rc<RefCell<Page>>) -> JsResult<url::Url> {
    let base = page.borrow().base();
    base.ok_or_else(|| type_error("the page has no address".into()))
}

/// Where who asks is: what its own names are relative to.
fn place_of(page: &Rc<RefCell<Page>>, path: Option<&Path>) -> JsResult<url::Url> {
    let own = path.and_then(Path::to_str);
    match own.and_then(|p| url::Url::parse(p).ok()) {
        Some(u) => Ok(u),
        None => base_of(page),
    }
}

/// Have the engine load a module and all that it imports, from what is here.
fn load(ctx: &mut Context, modules: &Modules, module: &Module) -> JsPromise {
    let before = modules.direct.replace(true);
    let loaded = module.load(ctx);
    loop {
        // The borrow ends before the job runs: it queues others.
        let next = modules.jobs.borrow_mut().pop();
        let Some(job) = next else { break };
        // What it comes to is said by the promise.
        let _ = runtime::run_at_once(job, ctx);
    }
    modules.direct.set(before);
    loaded
}

/// What a module imports.
fn imports_of(ctx: &mut Context, modules: &Modules, module: &Module) -> Vec<Result<Name, JsError>> {
    let before = modules.finding.replace(Some(Vec::new()));
    load(ctx, modules, module);
    let mut found = modules.finding.replace(before).unwrap_or_default();
    // They were asked for last first.
    found.reverse();
    found
}

/// Ask for a module that nobody has asked for.
fn fetch(page: &Rc<RefCell<Page>>, modules: &Modules, name: &Name, how: &How, integrity: &str) {
    let mut entries = modules.entries.borrow_mut();
    if entries.contains_key(name) {
        return;
    }
    if entries.len() >= MAX_MODULES {
        let e = type_error("the page has too many modules".into());
        entries.insert(name.clone(), Entry::Bad(e.into()));
        return;
    }
    entries.insert(name.clone(), Entry::Coming(how.clone()));
    page.borrow_mut().ask(Ask::Module(Box::new(Import {
        address: name.address.clone(),
        json: name.json,
        how: how.clone(),
        integrity: integrity.to_owned(),
    })));
}

fn fetch_all(
    page: &Rc<RefCell<Page>>,
    modules: &Modules,
    all: &[Result<Name, JsError>],
    how: &How,
) {
    for name in all.iter().flatten() {
        fetch(page, modules, name, how, "");
    }
}

/// Read a module, and ask for what it imports.
fn read(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    modules: &Modules,
    text: &str,
    at: Option<&str>,
    how: &How,
) -> JsResult<(Module, Vec<Result<Name, JsError>>)> {
    let source = Source::from_bytes(text);
    let module = match at {
        Some(at) => Module::parse(source.with_path(Path::new(at)), None, ctx),
        None => Module::parse(source, None, ctx),
    }?;
    let imports = imports_of(ctx, modules, &module);
    fetch_all(page, modules, &imports, how);
    Ok((module, imports))
}

/// Begin with a script of the page: find out what it needs. Returns its number, or none
/// when there is nothing to run.
pub(super) fn begin(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    node: NodeId,
    parsed: bool,
) -> JsResult<Option<u32>> {
    let shared = shared_of(page)?;
    let modules = &shared.modules;
    let (src, text, how, integrity) = {
        let p = page.borrow();
        let get = |name: &str| p.attribute_of(node, name);
        let how = How {
            nonce: get("nonce").filter(|n| !n.is_empty()),
            cookies: get("crossorigin")
                .is_some_and(|c| c.trim().eq_ignore_ascii_case("use-credentials")),
            parsed,
        };
        let integrity = get("integrity").unwrap_or_default().trim().to_owned();
        (get("src"), p.child_text(node), how, integrity)
    };
    let start = match src {
        Some(src) => {
            let address = Some(&src).filter(|s| !s.trim().is_empty());
            match address.and_then(|s| page.borrow().resolve(s)) {
                Some(address) => {
                    let name = Name {
                        address,
                        json: false,
                    };
                    fetch(page, modules, &name, &how, &integrity);
                    Start::Named(name)
                }
                None => Start::Bad(Why {
                    error: type_error("the script has no address".into()),
                    missing: true,
                }),
            }
        }
        None => {
            if text.is_empty() || !page.borrow_mut().outside.allows_script(node, &text) {
                return Ok(None);
            }
            match read(ctx, page, modules, &text, None, &how) {
                Ok((module, imports)) => Start::Here { module, imports },
                Err(e) => Start::Bad(e.into()),
            }
        }
    };
    let mut roots = modules.roots.borrow_mut();
    roots.push(Root { start });
    Ok(u32::try_from(roots.len() - 1).ok())
}

/// Begin with a module that is from `at` and here.
pub(super) fn begin_text(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    text: &str,
    at: &str,
) -> JsResult<u32> {
    let shared = shared_of(page)?;
    let how = How {
        nonce: None,
        cookies: false,
        parsed: false,
    };
    let start = match read(ctx, page, &shared.modules, text, Some(at), &how) {
        Ok((module, imports)) => Start::Here { module, imports },
        Err(e) => Start::Bad(e.into()),
    };
    let mut roots = shared.modules.roots.borrow_mut();
    roots.push(Root { start });
    Ok(u32::try_from(roots.len() - 1).unwrap_or(u32::MAX))
}

/// A module that was asked for is here, from `at`, or cannot be had.
pub(super) fn came(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    address: &str,
    json: bool,
    said: Option<(&str, &str)>,
) -> JsResult<()> {
    let shared = shared_of(page)?;
    let modules = &shared.modules;
    let name = Name {
        address: address.to_owned(),
        json,
    };
    let how = match modules.entries.borrow().get(&name) {
        Some(Entry::Coming(how)) => how.clone(),
        _ => return Ok(()),
    };
    let read = match said {
        None => Err(type_error(format!("the module '{address}' cannot be had"))),
        Some((text, _)) if json => {
            Module::parse_json(JsString::from(text), ctx).map(|m| (m, Vec::new()))
        }
        Some((text, at)) => read(ctx, page, modules, text, Some(at), &how),
    };
    let entry = match read {
        Ok((module, imports)) => Entry::Here {
            module,
            address: said.map(|s| s.1).unwrap_or(address).to_owned(),
            how,
            imports,
        },
        Err(error) => Entry::Bad(Why {
            error,
            missing: said.is_none(),
        }),
    };
    modules.entries.borrow_mut().insert(name, entry);
    settle_late(ctx, modules)
}

/// Whether everything is here that a script of the page needs, or cannot be had.
pub(super) fn is_here(shared: &Shared, id: u32) -> bool {
    !matches!(shared.modules.state_of_root(id), State::Coming)
}

/// Link a graph that is here, and run what of it has not run.
fn evaluate(ctx: &mut Context, modules: &Modules, module: &Module) -> JsResult<JsPromise> {
    match load(ctx, modules, module).state() {
        PromiseState::Fulfilled(_) => {}
        PromiseState::Rejected(e) => return Err(JsError::from_opaque(e)),
        PromiseState::Pending => return Err(type_error("a module is not here".into())),
    }
    module.link(ctx)?;
    module.evaluate(ctx)
}

/// Run a script of the page whose graph is here. Returns whether there was one to run.
pub(super) fn run(ctx: &mut Context, page: &Rc<RefCell<Page>>, id: u32) -> JsResult<bool> {
    let shared = shared_of(page)?;
    let modules = &shared.modules;
    if let State::Bad(why) = modules.state_of_root(id) {
        // One that cannot be had is told of by an event, and one that is wrong as any
        // script that is wrong.
        if !why.missing {
            runtime::caught(ctx, page, why.error);
        }
        return Ok(!why.missing);
    }
    let module = match modules.roots.borrow().get(id as usize).map(|r| &r.start) {
        Some(Start::Here { module, .. }) => Some(module.clone()),
        Some(Start::Named(name)) => modules.module(name),
        _ => None,
    };
    let Some(module) = module else {
        return Ok(false);
    };
    match evaluate(ctx, modules, &module) {
        Ok(done) => {
            let bad = NativeFunction::from_copy_closure(|_, args, ctx| {
                let page = boa::host_of::<Page>(ctx)?;
                let error = JsError::from_opaque(args.get_or_undefined(0).clone());
                runtime::caught(ctx, &page, error);
                Ok(JsValue::undefined())
            });
            let bad = FunctionObjectBuilder::new(ctx.realm(), bad).build();
            done.catch(bad, ctx)?;
            Ok(true)
        }
        Err(e) => {
            runtime::caught(ctx, page, e);
            Ok(true)
        }
    }
}

// ---- `import()` ---------------------------------------------------------------

/// See to those that `import()` asked for and that are here now.
fn settle_late(ctx: &mut Context, modules: &Modules) -> JsResult<()> {
    for i in 0.. {
        let name = match modules.late.borrow().get(i) {
            None => return Ok(()),
            Some(l) if l.started => continue,
            Some(l) => l.name.clone(),
        };
        let ran = match modules.state_of(&[Ok(name.clone())]) {
            State::Coming => continue,
            State::Bad(why) => Err(why.error),
            State::Here => match modules.module(&name) {
                Some(m) => evaluate(ctx, modules, &m),
                None => Err(type_error("the module is gone".into())),
            },
        };
        if let Some(l) = modules.late.borrow_mut().get_mut(i) {
            l.started = true;
        }
        match ran {
            Err(e) => {
                let e = e.into_opaque(ctx)?;
                finish_late(ctx, modules, i, Err(e))?;
            }
            Ok(done) => {
                let tell = |ctx: &mut Context, well: bool| {
                    let f = NativeFunction::from_copy_closure(move |_, args, ctx| {
                        let shared = shared_of(&boa::host_of::<Page>(ctx)?)?;
                        let modules = &shared.modules;
                        let came = if well {
                            let name = modules.late.borrow().get(i).map(|l| l.name.clone());
                            let module = name.and_then(|n| modules.module(&n));
                            Ok(module.map_or(JsValue::undefined(), |m| m.namespace(ctx).into()))
                        } else {
                            Err(args.get_or_undefined(0).clone())
                        };
                        finish_late(ctx, modules, i, came)?;
                        Ok(JsValue::undefined())
                    });
                    FunctionObjectBuilder::new(ctx.realm(), f).build()
                };
                let (well, bad) = (tell(ctx, true), tell(ctx, false));
                done.then(Some(well), Some(bad), ctx)?;
            }
        }
    }
    Ok(())
}

fn finish_late(
    ctx: &mut Context,
    modules: &Modules,
    i: usize,
    came: Result<JsValue, JsValue>,
) -> JsResult<()> {
    let waiting = match modules.late.borrow_mut().get_mut(i) {
        Some(l) => {
            l.done = Some(came.clone());
            std::mem::take(&mut l.waiting)
        }
        None => return Ok(()),
    };
    for w in waiting {
        tell(ctx, &w, &came)?;
    }
    Ok(())
}

fn tell(
    ctx: &mut Context,
    (well, bad): &(JsObject, JsObject),
    came: &Result<JsValue, JsValue>,
) -> JsResult<()> {
    let (f, v) = match came {
        Ok(v) => (well, v),
        Err(e) => (bad, e),
    };
    f.call(&JsValue::undefined(), std::slice::from_ref(v), ctx)?;
    Ok(())
}

/// Something to give for what `import()` asks for.
fn import(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    modules: &Modules,
    name: &Name,
    how: &How,
) -> JsResult<Module> {
    if let Some(l) = modules.late.borrow().iter().find(|l| l.name == *name) {
        return Ok(l.stand_in.clone());
    }
    match modules.state_of(&[Ok(name.clone())]) {
        State::Bad(why) => return Err(why.error),
        State::Here => {
            let gone = || type_error("the module is gone".into());
            let module = modules.module(name).ok_or_else(gone)?;
            // The engine loads it next, and finds everything loaded.
            load(ctx, modules, &module);
            return Ok(module);
        }
        State::Coming => {}
    }
    let i = modules.late.borrow().len();
    let then = NativeFunction::from_copy_closure(move |_, args, ctx| {
        let shared = shared_of(&boa::host_of::<Page>(ctx)?)?;
        let f = |v: &JsValue| {
            let f = v.as_callable();
            f.ok_or_else(|| type_error("not a function".into()))
        };
        let who = (f(args.get_or_undefined(0))?, f(args.get_or_undefined(1))?);
        let done = match shared.modules.late.borrow_mut().get_mut(i) {
            Some(l) if l.done.is_none() => {
                l.waiting.push(who);
                return Ok(JsValue::undefined());
            }
            l => l.and_then(|l| l.done.clone()),
        };
        if let Some(done) = done {
            tell(ctx, &who, &done)?;
        }
        Ok(JsValue::undefined())
    });
    let then = FunctionObjectBuilder::new(ctx.realm(), then).build();
    let has = SyntheticModuleInitializer::from_copy_closure_with_captures(
        |module, then: &JsObject, _| module.set_export(&js_string!("then"), then.clone().into()),
        then.into(),
    );
    let stand_in = Module::synthetic(&[js_string!("then")], has, None, None, ctx);
    modules.late.borrow_mut().push(Late {
        name: name.clone(),
        stand_in: stand_in.clone(),
        waiting: Vec::new(),
        done: None,
        started: false,
    });
    fetch(page, modules, name, how, "");
    // It may be one that cannot be asked for.
    if matches!(modules.state_of(&[Ok(name.clone())]), State::Bad(_)) {
        settle_late(ctx, modules)?;
    }
    Ok(stand_in)
}

/// What the engine asks for modules.
pub(crate) struct Loader {
    pub host: u64,
}

impl Loader {
    fn answer(
        &self,
        referrer: &Referrer,
        request: &ModuleRequest,
        ctx: &mut Context,
    ) -> JsResult<Module> {
        let page = boa::host_of::<Page>(ctx)
            .map_err(|_| type_error("there are no modules without a page".into()))?;
        let shared = runtime::lookup(self.host);
        let shared = shared.ok_or_else(|| type_error("the page is gone".into()))?;
        let modules = &shared.modules;
        let path = referrer.path().map(Path::to_path_buf);
        let name = name_of(&page, modules, path.as_deref(), request);
        if let Some(found) = &mut *modules.finding.borrow_mut() {
            found.push(name);
            return Err(type_error("not yet".into()));
        }
        let name = name?;
        if modules.direct.get() {
            let gone = || type_error("the module is not here".into());
            return modules.module(&name).ok_or_else(gone);
        }
        // As the one that asks was got.
        let how = path.as_deref().and_then(Path::to_str).and_then(|at| {
            let entries = modules.entries.borrow();
            entries.values().find_map(|e| match e {
                Entry::Here { address, how, .. } if address == at => Some(How {
                    parsed: false,
                    ..how.clone()
                }),
                _ => None,
            })
        });
        import(ctx, &page, modules, &name, &how.unwrap_or_default())
    }
}

fn name_of(
    page: &Rc<RefCell<Page>>,
    modules: &Modules,
    path: Option<&Path>,
    request: &ModuleRequest,
) -> JsResult<Name> {
    let mut json = false;
    for a in request.attributes() {
        let (key, value) = (
            a.key().to_std_string_lossy(),
            a.value().to_std_string_lossy(),
        );
        match (key.as_str(), value.as_str()) {
            ("type", "json") => json = true,
            ("type", _) => {
                return Err(type_error(format!(
                    "there are no modules of type '{value}'"
                )));
            }
            _ => {
                let said = format!("'{key}' says nothing about a module");
                return Err(JsNativeError::syntax().with_message(said).into());
            }
        }
    }
    let said = request.specifier().to_std_string_lossy();
    let address = modules.resolve(&said, &place_of(page, path)?)?;
    Ok(Name { address, json })
}

impl ModuleLoader for Loader {
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl Future<Output = JsResult<Module>> {
        let done = self.answer(&referrer, &request, &mut context.borrow_mut());
        std::future::ready(done)
    }

    fn init_import_meta(self: Rc<Self>, meta: &JsObject, module: &Module, ctx: &mut Context) {
        let done = (|| -> JsResult<()> {
            let page = boa::host_of::<Page>(ctx)?;
            let at = JsString::from(place_of(&page, module.path())?.as_str());
            meta.create_data_property_or_throw(js_string!("url"), at.clone(), ctx)?;
            let resolve = NativeFunction::from_copy_closure_with_captures(
                |_, args, at: &JsString, ctx| {
                    let page = boa::host_of::<Page>(ctx)?;
                    let shared = shared_of(&page)?;
                    let said = args.get_or_undefined(0).to_string(ctx)?;
                    let base = url::Url::parse(&at.to_std_string_lossy());
                    let base = base.map_err(|_| type_error("the module has no address".into()))?;
                    let found = shared.modules.resolve(&said.to_std_string_lossy(), &base)?;
                    Ok(JsString::from(found).into())
                },
                at,
            );
            let resolve = FunctionObjectBuilder::new(ctx.realm(), resolve)
                .name(js_string!("resolve"))
                .length(1)
                .build();
            meta.create_data_property_or_throw(js_string!("resolve"), resolve, ctx)?;
            Ok(())
        })();
        if let Err(e) = done
            && let Ok(page) = boa::host_of::<Page>(ctx)
        {
            runtime::caught(ctx, &page, e);
        }
    }
}

// ---- import maps --------------------------------------------------------------

/// Take in an import map (HTML, "parse an import map string"). What an earlier one says
/// stays.
pub(super) fn add_map(ctx: &mut Context, page: &Rc<RefCell<Page>>, text: &str) -> JsResult<()> {
    let shared = shared_of(page)?;
    let base = base_of(page)?;
    let wrong = |what: &str| type_error(format!("the import map's {what} is no object"));
    let read = super::fetch::json(ctx, page, text)?;
    let read = read.as_object().ok_or_else(|| wrong("whole"))?;
    let part = |name: &str, ctx: &mut Context| -> JsResult<Option<JsObject>> {
        let v = read.get(JsString::from(name), ctx)?;
        if v.is_undefined() {
            return Ok(None);
        }
        v.as_object().map(Some).ok_or_else(|| wrong(name))
    };
    let mut new = Map::default();
    if let Some(imports) = part("imports", ctx)? {
        new.imports = read_imports(ctx, &imports, &base)?;
    }
    if let Some(scopes) = part("scopes", ctx)? {
        for (scope, imports) in members(ctx, &scopes)? {
            let imports = imports.as_object().ok_or_else(|| wrong("scope"))?;
            let imports = read_imports(ctx, &imports, &base)?;
            if let Ok(scope) = base.join(&scope) {
                new.scopes.insert(scope.into(), imports);
            }
        }
    }
    let mut map = shared.modules.map.borrow_mut();
    let add = |to: &mut Imports, from: Imports| {
        for (name, address) in from {
            to.entry(name).or_insert(address);
        }
    };
    add(&mut map.imports, new.imports);
    for (scope, imports) in new.scopes {
        add(map.scopes.entry(scope).or_default(), imports);
    }
    Ok(())
}

fn members(ctx: &mut Context, of: &JsObject) -> JsResult<Vec<(String, JsValue)>> {
    let mut out = Vec::new();
    for key in of.own_property_keys(ctx)? {
        let name = match &key {
            PropertyKey::String(s) => s.to_std_string_lossy(),
            PropertyKey::Index(i) => i.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        out.push((name, of.get(key, ctx)?));
    }
    Ok(out)
}

fn read_imports(ctx: &mut Context, of: &JsObject, base: &url::Url) -> JsResult<Imports> {
    let address = |said: &str| {
        let relative = ["/", "./", "../"].iter().any(|s| said.starts_with(s));
        let url = if relative {
            base.join(said)
        } else {
            url::Url::parse(said)
        };
        url.ok().map(String::from)
    };
    let mut out = Imports::new();
    for (name, to) in members(ctx, of)? {
        if name.is_empty() {
            continue;
        }
        let to = to.as_string().map(|s| s.to_std_string_lossy());
        let to = to.and_then(|to| address(&to));
        // What stands for many has to lead to many.
        let to = to.filter(|to| !name.ends_with('/') || to.ends_with('/'));
        out.insert(address(&name).unwrap_or(name), to);
    }
    Ok(out)
}
