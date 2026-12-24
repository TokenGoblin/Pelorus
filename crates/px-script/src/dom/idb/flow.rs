//! What happens when: databases being opened, transactions one after the other, and what is
//! told of it. Everything here that tells script something is a task of its own.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;

use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsResult, JsValue};
use px_websec::shelf::{self, MAX_BYTES, MAX_NAME_BYTES, MAX_RECORD_BYTES, RECORD_COST, Step};

use super::super::events::{self, Event};
use super::super::host::{IDBTransactionMode, rt};
use super::super::things::Thing;
use super::super::{Ask, Key as At, Page, hold, parcel, rest};
use super::data::{Contents, From, Key, Path, Range, Way};
use super::{
    Base, Database, Deal, Op, Own, Piece, Put, Shared, Shelf, Undo, Wanted, cursor_of, hold_value,
    keys, keys_for, platform, raise, value_in,
};

/// The most of what a transaction did that goes in one message.
const PIECE: usize = 1 << 20;

const FORTH: Way = Way {
    back: false,
    once: false,
};

/// Why something could not be done, as the name of an exception and what it says.
type Why = (&'static str, &'static str);

// -- telling script ----------------------------------------------------------------------

/// What came of telling script something.
struct Heard {
    /// Nobody said that it is seen to.
    left: bool,
    /// A listener failed.
    threw: bool,
}

fn tell(ctx: &mut Context, page: &Shared, at: At, event: Event) -> JsResult<Heard> {
    let event = {
        let mut p = page.borrow_mut();
        p.threw = false;
        p.things.add(Thing::Event(Box::new(event)))
    };
    let left = events::dispatch(ctx, page, at, event, false)?;
    let threw = std::mem::take(&mut page.borrow_mut().threw);
    Ok(Heard { left, threw })
}

fn plain(page: &Shared, kind: &str, up: bool, may_stop: bool) -> Event {
    let now = (page.borrow().now_ms)();
    let mut e = Event::new("Event", kind.to_owned(), Vec::new(), now);
    (e.bubbles, e.cancelable, e.trusted) = (up, may_stop, true);
    e
}

/// An `IDBVersionChangeEvent`. `new` is none for a database that is deleted.
fn versions(page: &Shared, kind: &str, old: u64, new: Option<u64>) -> Event {
    #[allow(clippy::cast_precision_loss, reason = "no version is longer than that")]
    let number = |n: u64| rt::ScriptValue::Number(n as f64);
    let members = vec![
        ("oldVersion", number(old)),
        ("newVersion", new.map_or(rt::ScriptValue::Null, number)),
    ];
    let now = (page.borrow().now_ms)();
    let mut e = Event::new("IDBVersionChangeEvent", kind.to_owned(), members, now);
    e.trusted = true;
    e
}

fn error_value(ctx: &mut Context, why: Why) -> JsResult<rt::ScriptValue> {
    let v = raise(ctx, why.0, why.1).into_opaque(ctx)?;
    hold_value(ctx, &v)
}

/// A request is done.
fn finish(page: &Shared, at: At, result: rt::ScriptValue, error: rt::ScriptValue) {
    if let Ok(r) = page.borrow_mut().idb_request_mut(at) {
        (r.done, r.result, r.error) = (true, result, error);
    }
}

// -- opening -------------------------------------------------------------------------------

/// See to whoever waits for a database, as a task.
pub(super) fn poke(ctx: &mut Context, page: &Shared, name: String) {
    page.borrow_mut().idb.pokes.push_back(name);
    crate::runtime::as_a_task(ctx, page, |ctx, page| {
        let name = page.borrow_mut().idb.pokes.pop_front();
        name.map_or(Ok(()), |n| see_to(ctx, page, &n))
    });
}

/// What is to be done for the first that waits for a database.
enum Next {
    Nothing,
    /// It cannot be opened.
    Fail(At, Why),
    /// Its connections are told that it is to change.
    Warn(Vec<At>, u64, Option<u64>),
    /// It is told that they are in its way.
    Blocked(At, u64, Option<u64>),
    Open(At),
    Make(At, u64),
    Delete(At, u64),
}

fn next_of(p: &mut Page, name: &str) -> Next {
    let too_long = name.len() > MAX_NAME_BYTES;
    let Some(base) = p.idb.bases.get_mut(name) else {
        return Next::Nothing;
    };
    let Some(first) = base.opens.front().filter(|_| !base.busy) else {
        return Next::Nothing;
    };
    let request = first.request;
    if too_long {
        return Next::Fail(request, ("QuotaExceededError", "that name is too long"));
    }
    if !base.here {
        return Next::Nothing;
    }
    let had = base.contents.version;
    let new = match first.what {
        None => None,
        Some(wanted) => {
            let wanted = wanted.unwrap_or(had.max(1));
            if wanted < had {
                let why = "the database has a later version";
                return Next::Fail(request, ("VersionError", why));
            }
            if wanted == had {
                return Next::Open(request);
            }
            Some(wanted)
        }
    };
    let told = std::mem::replace(&mut base.told, true);
    let all = base.connections.clone();
    let blocked = base.blocked;
    if !all.is_empty() {
        if !told {
            return Next::Warn(all, had, new);
        }
        if !blocked {
            // Those that are to be closed are, once their transactions are over.
            let open = |c: &At| p.idb_db(*c).is_ok_and(|d| !d.closed);
            if all.iter().any(open) {
                if let Some(base) = p.idb.bases.get_mut(name) {
                    base.blocked = true;
                }
                return Next::Blocked(request, had, new);
            }
        }
        return Next::Nothing;
    }
    match new {
        Some(v) => Next::Make(request, v),
        None => Next::Delete(request, had),
    }
}

fn see_to(ctx: &mut Context, page: &Shared, name: &str) -> JsResult<()> {
    let next = next_of(&mut page.borrow_mut(), name);
    match next {
        Next::Nothing => Ok(()),
        Next::Fail(request, why) => {
            let error = error_value(ctx, why)?;
            opened(ctx, page, name, request, Err(error))
        }
        Next::Warn(all, old, new) => {
            for db in all {
                if page.borrow().idb_db(db).is_ok_and(|d| !d.closed) {
                    let event = versions(page, "versionchange", old, new);
                    tell(ctx, page, db, event)?;
                }
            }
            poke(ctx, page, name.to_owned());
            Ok(())
        }
        Next::Blocked(request, old, new) => {
            let event = versions(page, "blocked", old, new);
            tell(ctx, page, request, event).map(drop)
        }
        Next::Open(request) => {
            let db = connect(ctx, page, name)?;
            opened(ctx, page, name, request, Ok(platform(db, "IDBDatabase")))
        }
        Next::Make(request, version) => make(ctx, page, name, request, version),
        Next::Delete(request, old) => {
            {
                let mut p = page.borrow_mut();
                if let Some(base) = p.idb.bases.get_mut(name) {
                    base.contents = Contents::default();
                    base.waiting.push_back(Own {
                        all: true,
                        cleared: BTreeSet::new(),
                        touched: BTreeSet::new(),
                    });
                    base.opens.pop_front();
                    (base.told, base.blocked) = (false, false);
                }
                p.ask(Ask::Shelve {
                    name: name.to_owned(),
                    steps: shelf::in_pieces([Step::Gone], PIECE),
                });
            }
            finish(
                page,
                request,
                rt::ScriptValue::Undefined,
                rt::ScriptValue::Null,
            );
            let event = versions(page, "success", old, None);
            tell(ctx, page, request, event)?;
            rest(page, request);
            poke(ctx, page, name.to_owned());
            Ok(())
        }
    }
}

/// A new connection.
fn connect(ctx: &mut Context, page: &Shared, name: &str) -> JsResult<At> {
    let db = {
        let mut p = page.borrow_mut();
        let version = p.base_contents(name).map_or(0, |c| c.version);
        let db = p.idb_add(Piece::Database(Database {
            name: name.to_owned(),
            version,
            closed: false,
        }));
        if let Some(base) = p.idb.bases.get_mut(name) {
            base.connections.push(db);
        }
        db
    };
    hold(ctx, page, db)?;
    Ok(db)
}

/// The first that waited for a database has it, or does not get it.
fn opened(
    ctx: &mut Context,
    page: &Shared,
    name: &str,
    request: At,
    what: Result<rt::ScriptValue, rt::ScriptValue>,
) -> JsResult<()> {
    if let Some(base) = page.borrow_mut().idb.bases.get_mut(name) {
        base.opens.pop_front();
        (base.busy, base.told, base.blocked) = (false, false, false);
    }
    let event = match what {
        Ok(result) => {
            finish(page, request, result, rt::ScriptValue::Null);
            plain(page, "success", false, false)
        }
        Err(error) => {
            finish(page, request, rt::ScriptValue::Undefined, error);
            plain(page, "error", true, true)
        }
    };
    tell(ctx, page, request, event)?;
    rest(page, request);
    poke(ctx, page, name.to_owned());
    Ok(())
}

/// Make a database, or make it anew: script is told, and does it in a transaction.
fn make(ctx: &mut Context, page: &Shared, name: &str, request: At, version: u64) -> JsResult<()> {
    let old = {
        let mut p = page.borrow_mut();
        let Some(base) = p.idb.bases.get_mut(name) else {
            return Ok(());
        };
        base.busy = true;
        std::mem::replace(&mut base.contents.version, version)
    };
    let db = connect(ctx, page, name)?;
    let mode = IDBTransactionMode::Versionchange;
    let deal = add_deal(page, (db, name.to_owned()), BTreeSet::new(), mode);
    hold(ctx, page, deal)?;
    {
        let mut p = page.borrow_mut();
        let mut before = p.base_contents(name).cloned().unwrap_or_default();
        before.version = old;
        if let Ok(d) = p.idb_deal_mut(deal) {
            (d.before, d.shaped) = (Some(Box::new(before)), true);
            d.opening = Some(request);
            // Nothing of it is done before script was told.
            d.coming = true;
        }
        if let Ok(r) = p.idb_request_mut(request) {
            r.deal = Some(deal);
        }
    }
    let result = platform(db, "IDBDatabase");
    finish(page, request, result, rt::ScriptValue::Null);
    let event = versions(page, "upgradeneeded", old, Some(version));
    let heard = tell(ctx, page, request, event)?;
    if let Ok(d) = page.borrow_mut().idb_deal_mut(deal) {
        d.coming = false;
    }
    if heard.threw {
        let error = error_value(ctx, ("AbortError", "a listener failed"))?;
        give_up(ctx, page, deal, error);
    }
    go_on(ctx, page, deal);
    Ok(())
}

/// `db.close()`.
pub(super) fn close(ctx: &mut Context, page: &Shared, db: At) {
    let name = {
        let mut p = page.borrow_mut();
        let Ok(d) = p.idb_db_mut(db) else { return };
        d.closed = true;
        d.name.clone()
    };
    if closed(&mut page.borrow_mut(), db, &name) {
        rest(page, db);
        poke(ctx, page, name);
    }
}

/// A connection that is to be closed is, if none of its transactions goes on.
fn closed(p: &mut Page, db: At, name: &str) -> bool {
    let live = p.idb.live.iter();
    let mut live = live.filter(|d| p.idb_deal(**d).is_ok_and(|d| d.db == db));
    if live.next().is_some() || !p.idb_db(db).is_ok_and(|d| d.closed) {
        return false;
    }
    let Some(base) = p.idb.bases.get_mut(name) else {
        return false;
    };
    let before = base.connections.len();
    base.connections.retain(|c| *c != db);
    base.connections.len() != before
}

// -- transactions -----------------------------------------------------------------------------

fn add_deal(
    page: &Shared,
    (db, base): (At, String),
    scope: BTreeSet<String>,
    mode: IDBTransactionMode,
) -> At {
    let mut p = page.borrow_mut();
    let deal = p.idb_add(Piece::Deal(Box::new(Deal {
        base,
        db,
        scope,
        mode,
        over: false,
        closing: false,
        coming: false,
        queue: VecDeque::new(),
        error: rt::ScriptValue::Null,
        opening: None,
        objects: HashMap::new(),
        cursors: Vec::new(),
        before: None,
        undo: Vec::new(),
        shaped: false,
        cleared: BTreeSet::new(),
        touched: BTreeSet::new(),
    })));
    p.idb.live.push(deal);
    deal
}

/// A new transaction. It is over soon when nothing is asked of it.
pub(super) fn begin(
    ctx: &mut Context,
    page: &Shared,
    of: (At, String),
    scope: BTreeSet<String>,
    mode: IDBTransactionMode,
) -> JsResult<At> {
    let deal = add_deal(page, of, scope, mode);
    hold(ctx, page, deal)?;
    go_on(ctx, page, deal);
    Ok(deal)
}

/// Whether nothing before it is in its way.
fn may_go(p: &Page, at: At) -> bool {
    let Ok(this) = p.idb_deal(at) else {
        return false;
    };
    for other in p.idb.live.iter().take_while(|d| **d != at) {
        let Ok(d) = p.idb_deal(*other) else { continue };
        let writes = |d: &Deal| d.mode != IDBTransactionMode::Readonly;
        if d.base == this.base
            && (writes(d) || writes(this))
            && (d.scope.is_empty() || !d.scope.is_disjoint(&this.scope))
        {
            return false;
        }
    }
    true
}

/// Go on with a transaction, as a task, unless one is to come already.
pub(super) fn go_on(ctx: &mut Context, page: &Shared, deal: At) {
    let coming = match page.borrow_mut().idb_deal_mut(deal) {
        Ok(d) => std::mem::replace(&mut d.coming, true),
        Err(_) => true,
    };
    if !coming {
        crate::runtime::as_a_task(ctx, page, move |ctx, page| step(ctx, page, deal));
    }
}

fn step(ctx: &mut Context, page: &Shared, at: At) -> JsResult<()> {
    let wanted = {
        let mut p = page.borrow_mut();
        let may = may_go(&p, at);
        let Ok(d) = p.idb_deal_mut(at) else {
            return Ok(());
        };
        if d.over || !may {
            // The end of the one before it goes on with it.
            d.coming = false;
            return Ok(());
        }
        d.queue.pop_front()
    };
    let Some(Wanted { request, op }) = wanted else {
        return end(ctx, page, at);
    };
    let done = run(ctx, page, at, op)?;
    let why = match (request, done) {
        (None, Ok(_)) => None,
        (None, Err(why)) => Some(error_value(ctx, why)?),
        (Some(r), Ok(result)) => {
            // One with a cursor may be told more, for as long as the transaction goes on.
            let more = matches!(result, rt::ScriptValue::Platform(..));
            finish(page, r, result, rt::ScriptValue::Null);
            let event = plain(page, "success", false, false);
            let heard = tell(ctx, page, r, event)?;
            if !more {
                rest(page, r);
            }
            let why = ("AbortError", "a listener failed");
            heard.threw.then(|| error_value(ctx, why)).transpose()?
        }
        (Some(r), Err(why)) => {
            let error = error_value(ctx, why)?;
            finish(page, r, rt::ScriptValue::Undefined, error.clone());
            let event = plain(page, "error", true, true);
            let heard = tell(ctx, page, r, event)?;
            rest(page, r);
            if heard.threw {
                Some(error_value(ctx, ("AbortError", "a listener failed"))?)
            } else {
                heard.left.then_some(error)
            }
        }
    };
    if let Some(error) = why {
        give_up(ctx, page, at, error);
    }
    if let Ok(d) = page.borrow_mut().idb_deal_mut(at) {
        d.coming = false;
    }
    go_on(ctx, page, at);
    Ok(())
}

/// Nothing more is asked of a transaction, so what it did stays.
fn end(ctx: &mut Context, page: &Shared, at: At) -> JsResult<()> {
    {
        let mut p = page.borrow_mut();
        let Ok(d) = p.idb_deal_mut(at) else {
            return Ok(());
        };
        d.over = true;
        let name = d.base.clone();
        let own = Own {
            all: false,
            cleared: std::mem::take(&mut d.cleared),
            touched: std::mem::take(&mut d.touched),
        };
        let shaped = d.shaped;
        d.undo.clear();
        d.before = None;
        if (shaped || !own.cleared.is_empty() || !own.touched.is_empty())
            && let Some(base) = p.idb.bases.get_mut(&name)
        {
            let c = &base.contents;
            let shape = shaped.then(|| c.shape_step());
            let clear = own
                .cleared
                .iter()
                .map(|store| Step::Clear { store: *store });
            let records = own
                .touched
                .iter()
                .map(|(store, key)| c.step_of(*store, key));
            let steps = shape.into_iter().chain(clear).chain(records);
            let steps = shelf::in_pieces(steps, PIECE);
            base.waiting.push_back(own);
            p.ask(Ask::Shelve { name, steps });
        }
    }
    let event = plain(page, "complete", false, false);
    tell(ctx, page, at, event)?;
    after(ctx, page, at, false)
}

/// A transaction is over: whoever waited for that goes on.
fn after(ctx: &mut Context, page: &Shared, at: At, gave_up: bool) -> JsResult<()> {
    rest(page, at);
    let (db, name, opening, waiting, cursors) = {
        let mut p = page.borrow_mut();
        p.idb.live.retain(|d| *d != at);
        let Ok(d) = p.idb_deal_mut(at) else {
            return Ok(());
        };
        d.objects.clear();
        let (db, name, opening) = (d.db, d.base.clone(), d.opening.take());
        let cursors = std::mem::take(&mut d.cursors);
        (db, name, opening, p.idb.live.clone(), cursors)
    };
    for (request, cursor) in cursors {
        rest(page, request);
        page.borrow_mut().busy.remove(&cursor);
    }
    for deal in waiting {
        go_on(ctx, page, deal);
    }
    if let Some(request) = opening {
        let open = page.borrow().idb_db(db).is_ok_and(|d| !d.closed);
        if let Ok(r) = page.borrow_mut().idb_request_mut(request) {
            r.deal = None;
        }
        let what = if gave_up {
            let why = ("AbortError", "making the database was given up");
            Err(error_value(ctx, why)?)
        } else if open {
            Ok(platform(db, "IDBDatabase"))
        } else {
            Err(error_value(ctx, ("AbortError", "it was closed"))?)
        };
        if what.is_err() {
            close(ctx, page, db);
        }
        return opened(ctx, page, &name, request, what);
    }
    if closed(&mut page.borrow_mut(), db, &name) {
        rest(page, db);
        poke(ctx, page, name);
    }
    Ok(())
}

/// Give a transaction up: everything is as it was before. Script is told as a task.
pub(super) fn give_up(ctx: &mut Context, page: &Shared, at: At, error: rt::ScriptValue) {
    {
        let mut p = page.borrow_mut();
        let Ok(d) = p.idb_deal_mut(at) else { return };
        if std::mem::replace(&mut d.over, true) {
            return;
        }
        d.error = error;
        let asked = d.queue.drain(..).filter_map(|w| w.request).collect();
        let (undo, before) = (std::mem::take(&mut d.undo), d.before.take());
        (d.shaped, d.cleared, d.touched) = (false, BTreeSet::new(), BTreeSet::new());
        let (name, db) = (d.base.clone(), d.db);
        let old = before.as_ref().map(|b| b.version);
        if let Some(base) = p.idb.bases.get_mut(&name) {
            if let Some(before) = before {
                base.contents = *before;
            }
            for one in undo.into_iter().rev() {
                match one {
                    Undo::Record(store, key, Some(r)) => drop(base.contents.put(store, key, r)),
                    Undo::Record(store, key, None) => drop(base.contents.take(store, &key)),
                    Undo::Next(store, next) => {
                        if let Some(s) = base.contents.shape.store_mut(store) {
                            s.next = next;
                        }
                    }
                }
            }
        }
        if let (Some(old), Ok(db)) = (old, p.idb_db_mut(db)) {
            db.version = old;
        }
        p.idb.ended.push_back((at, asked));
    }
    crate::runtime::as_a_task(ctx, page, tell_end);
}

fn tell_end(ctx: &mut Context, page: &Shared) -> JsResult<()> {
    let next = page.borrow_mut().idb.ended.pop_front();
    let Some((at, asked)) = next else {
        return Ok(());
    };
    for r in asked {
        let error = error_value(ctx, ("AbortError", "the transaction was given up"))?;
        finish(page, r, rt::ScriptValue::Undefined, error);
        let event = plain(page, "error", true, true);
        tell(ctx, page, r, event)?;
        rest(page, r);
    }
    let event = plain(page, "abort", true, false);
    tell(ctx, page, at, event)?;
    after(ctx, page, at, true)
}

// -- doing what was asked ---------------------------------------------------------------------

/// Do something in the copy, with the transaction that it is for.
fn with<T>(
    page: &Shared,
    at: At,
    f: impl FnOnce(&mut Contents, &mut Deal) -> Result<T, Why>,
) -> Result<T, Why> {
    const GONE: Why = ("UnknownError", "the database is not there");
    let mut p = page.borrow_mut();
    let Ok(d) = p.idb_deal(at) else {
        return Err(GONE);
    };
    let name = d.base.clone();
    // Taken out for as long as it takes, since the transaction is changed too.
    let base = p.idb.bases.get_mut(&name);
    let Some(mut contents) = base.map(|b| std::mem::take(&mut b.contents)) else {
        return Err(GONE);
    };
    let done = match p.idb_deal_mut(at) {
        Ok(deal) => f(&mut contents, deal),
        Err(_) => Err(GONE),
    };
    if let Some(base) = p.idb.bases.get_mut(&name) {
        base.contents = contents;
    }
    done
}

fn list(ctx: &mut Context, all: Vec<JsValue>) -> JsResult<rt::ScriptValue> {
    let list = JsArray::from_iter(all, ctx).into();
    hold_value(ctx, &list)
}

#[allow(clippy::too_many_lines, reason = "one arm for each thing to be asked")]
fn run(ctx: &mut Context, page: &Shared, at: At, op: Op) -> JsResult<Result<rt::ScriptValue, Why>> {
    Ok(match op {
        Op::Put(put) => return run_put(ctx, page, at, *put),
        Op::Delete(store, range) => with(page, at, |c, d| {
            let from = From { store, index: None };
            let mut after = None;
            while let Some((key, _)) = c.next(from, &range, FORTH, after.as_ref(), None) {
                take(c, d, store, &key);
                after = Some((key.clone(), key));
            }
            Ok(rt::ScriptValue::Undefined)
        }),
        Op::Clear(store) => with(page, at, |c, d| {
            empty(c, d, store);
            Ok(rt::ScriptValue::Undefined)
        }),
        Op::Get(from, range, value) => {
            let found = with(page, at, |c, _| {
                let place = c.next(from, &range, FORTH, None, None);
                Ok(place.map(|(_, key)| {
                    let bytes = c.get(from.store, &key).map(|r| r.value.clone());
                    (key, bytes)
                }))
            });
            match found {
                Err(why) => Err(why),
                Ok(None) => Ok(rt::ScriptValue::Undefined),
                Ok(Some((_, Some(bytes)))) if value => {
                    let v = value_in(ctx, page, &bytes)?;
                    Ok(hold_value(ctx, &v)?)
                }
                Ok(Some((key, _))) => {
                    let v = keys::value_of(ctx, &key)?;
                    Ok(hold_value(ctx, &v)?)
                }
            }
        }
        Op::All(from, range, values, most) => {
            let found = with(page, at, |c, _| {
                let mut all = Vec::new();
                let mut after = None;
                while all.len() < most
                    && let Some(place) = c.next(from, &range, FORTH, after.as_ref(), None)
                {
                    let bytes = c.get(from.store, &place.1).map(|r| r.value.clone());
                    all.push((place.1.clone(), bytes));
                    after = Some(place);
                }
                Ok(all)
            });
            match found {
                Err(why) => Err(why),
                Ok(all) => {
                    let mut out = Vec::with_capacity(all.len());
                    for (key, bytes) in all {
                        out.push(match bytes.filter(|_| values) {
                            Some(b) => value_in(ctx, page, &b)?,
                            None => keys::value_of(ctx, &key)?,
                        });
                    }
                    Ok(list(ctx, out)?)
                }
            }
        }
        Op::Count(from, range) => with(page, at, |c, _| {
            let mut n = 0;
            if from.index.is_none() && range == Range::default() {
                n = c.len(from.store);
            } else {
                let mut after = None;
                while let Some(place) = c.next(from, &range, FORTH, after.as_ref(), None) {
                    n += 1;
                    after = Some(place);
                }
            }
            Ok(rt::ScriptValue::Number(
                u32::try_from(n).map_or(f64::MAX, f64::from),
            ))
        }),
        Op::Cursor(cursor) => run_cursor(page, at, cursor),
        Op::Fill(store, index) => return fill(ctx, page, at, store, index),
        Op::DropStore(store) => with(page, at, |c, d| {
            empty(c, d, store);
            Ok(rt::ScriptValue::Undefined)
        }),
        Op::DropIndex(store, index) => with(page, at, |c, d| {
            c.drop_index(store, index);
            d.touched
                .extend(c.keys(store).into_iter().map(|k| (store, k)));
            Ok(rt::ScriptValue::Undefined)
        }),
    })
}

fn take(c: &mut Contents, d: &mut Deal, store: u32, key: &Key) {
    if let Some(old) = c.take(store, key) {
        d.undo.push(Undo::Record(store, key.clone(), Some(old)));
        d.touched.insert((store, key.clone()));
    }
}

fn empty(c: &mut Contents, d: &mut Deal, store: u32) {
    for key in c.keys(store) {
        take(c, d, store, &key);
    }
    d.touched.retain(|(s, _)| *s != store);
    d.cleared.insert(store);
}

/// The largest key that is made.
const LAST: u64 = 1 << 53;

fn run_put(
    ctx: &mut Context,
    page: &Shared,
    at: At,
    mut put: Put,
) -> JsResult<Result<rt::ScriptValue, Why>> {
    // A number that script gives counts for those that are made after it.
    let mut given = None;
    if let Some(key) = &put.key {
        let v = keys::value_of(ctx, key)?;
        given = v.as_number().map(f64::floor).filter(|n| *n >= 1.0);
    }
    let made = with(page, at, |c, d| {
        let Some(store) = c.shape.store_mut(put.store).filter(|s| s.auto) else {
            return Ok((None, None));
        };
        let next = store.next;
        let own = put.key.is_none();
        if own {
            if next > LAST {
                return Err(("ConstraintError", "there are no more keys"));
            }
            store.next = next + 1;
        } else if let Some(n) = given {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "it is a whole number, and what is too much is the most"
            )]
            let after = (n as u64).min(LAST).saturating_add(1);
            store.next = next.max(after);
        }
        let changed = store.next != next;
        if changed {
            d.undo.push(Undo::Next(put.store, next));
            d.shaped = true;
        }
        Ok((own.then_some(next), changed.then_some(next)))
    });
    let (made, was) = match made {
        Ok(m) => m,
        Err(why) => return Ok(Err(why)),
    };
    if let Some(n) = made {
        #[allow(clippy::cast_precision_loss, reason = "it is at most 2^53")]
        let n = JsValue::from(n as f64);
        put.key = keys::key_of(ctx, &n)?;
        if let Some(path) = &put.inject {
            let value = value_in(ctx, page, &put.record.value)?;
            keys::put_in(ctx, &value, path, n)?;
            put.record.value =
                parcel::wrap_up(ctx, page, &value, &[], px_websec::parcel::MOST_BYTES)?.into();
            let store = {
                let p = page.borrow();
                let c = p.contents_of(at).ok();
                c.and_then(|c| c.shape.store(put.store).cloned())
            };
            if let Some(store) = store {
                put.record.by = keys_for(ctx, &value, &store)?;
            }
        }
    }
    let Some(key) = put.key else {
        return Ok(Err(("DataError", "there is no key")));
    };
    let (store, record, add) = (put.store, put.record, put.add);
    let done = with(page, at, |c, d| {
        if add && c.get(store, &key).is_some() {
            return Err(("ConstraintError", "there is a record with that key"));
        }
        let unique = |id: u32| {
            let all = c.shape.store(store).map(|s| s.indexes.values());
            all.into_iter().flatten().any(|i| i.id == id && i.unique)
        };
        let mut by = record.by.iter();
        if by.any(|(id, k)| unique(*id) && c.is_taken(*id, k, Some(&key))) {
            return Err(("ConstraintError", "another record has that key in an index"));
        }
        let cost = record.cost(&key);
        if cost > MAX_RECORD_BYTES || c.bytes() + cost + RECORD_COST > MAX_BYTES {
            return Err(("QuotaExceededError", "there is no room for this"));
        }
        let old = c.put(store, key.clone(), record);
        d.undo.push(Undo::Record(store, key.clone(), old));
        d.touched.insert((store, key.clone()));
        Ok(())
    });
    if done.is_err()
        && let Some(next) = was
    {
        // A key that nothing got is made again.
        let _ = with(page, at, |c, d| {
            if let Some(s) = c.shape.store_mut(store) {
                s.next = next;
            }
            d.undo.pop();
            Ok(())
        });
    }
    Ok(match done {
        Err(why) => Err(why),
        Ok(()) => {
            let v = keys::value_of(ctx, &key)?;
            Ok(hold_value(ctx, &v)?)
        }
    })
}

fn run_cursor(page: &Shared, at: At, cursor: At) -> Result<rt::ScriptValue, Why> {
    const GONE: Why = ("UnknownError", "the cursor is not there");
    let (from, range, way, mut place, to, steps, values) = {
        let mut p = page.borrow_mut();
        let Ok(c) = p.idb_cursor_mut(cursor) else {
            return Err(GONE);
        };
        let (range, place, to) = (c.range.clone(), c.at.take(), c.to.take());
        (c.from, range, c.way, place, to, c.steps, c.values)
    };
    let bytes = with(page, at, |c, _| {
        for _ in 0..steps {
            place = c.next(from, &range, way, place.as_ref(), to.as_ref());
            if place.is_none() {
                return Ok(None);
            }
        }
        let record = place.as_ref().and_then(|(_, key)| c.get(from.store, key));
        Ok(record.map(|r| r.value.clone()))
    })?;
    let mut p = page.borrow_mut();
    let Ok(c) = p.idb_cursor_mut(cursor) else {
        return Err(GONE);
    };
    (c.got, c.at, c.bytes, c.value) = (place.is_some(), place, bytes, None);
    if !c.got {
        return Ok(rt::ScriptValue::Null);
    }
    Ok(cursor_of(cursor, values))
}

/// Put every record of a store into an index that is new.
fn fill(
    ctx: &mut Context,
    page: &Shared,
    at: At,
    store: u32,
    id: u32,
) -> JsResult<Result<rt::ScriptValue, Why>> {
    let found = with(page, at, |c, _| {
        let there = c.shape.store(store);
        let index = there.and_then(|s| s.indexes.values().find(|i| i.id == id));
        Ok(index.cloned().map(|i| (i, c.keys(store))))
    });
    let (index, keys_there) = match found {
        Ok(Some(f)) => f,
        // It was deleted since.
        Ok(None) => return Ok(Ok(rt::ScriptValue::Undefined)),
        Err(why) => return Ok(Err(why)),
    };
    for key in keys_there {
        let bytes = with(page, at, |c, _| {
            Ok(c.get(store, &key).map(|r| r.value.clone()))
        });
        let Ok(Some(bytes)) = bytes else { continue };
        let value = value_in(ctx, page, &bytes)?;
        let path: &Path = &index.path;
        let Ok(by) = keys::keys_in(ctx, &value, path, index.multi)? else {
            continue;
        };
        let done = with(page, at, |c, d| {
            let mut all = by.iter();
            if index.unique && all.any(|k| c.is_taken(id, k, Some(&key))) {
                let why = "two records have the same key in the index";
                return Err(("ConstraintError", why));
            }
            let Some(mut record) = c.get(store, &key).cloned() else {
                return Ok(());
            };
            record.by.retain(|(i, _)| *i != id);
            record.by.extend(by.into_iter().map(|k| (id, k)));
            c.put(store, key.clone(), record);
            d.touched.insert((store, key.clone()));
            Ok(())
        });
        if let Err(why) = done {
            return Ok(Err(why));
        }
    }
    Ok(Ok(rt::ScriptValue::Undefined))
}

// -- what comes from the window ----------------------------------------------------------------

/// The window says something of a database ([`crate::Host::shelf`]).
pub(in crate::dom) fn came(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    name: &str,
    what: Shelf,
    bytes: &[u8],
    last: bool,
) -> JsResult<()> {
    let mut upset = false;
    {
        let mut p = page.borrow_mut();
        let Some(base) = p.idb.bases.get_mut(name) else {
            return Ok(());
        };
        match what {
            Shelf::Yours => {
                base.waiting.pop_front();
                return Ok(());
            }
            Shelf::Whole => {
                for step in shelf::from_bytes(bytes).unwrap_or_default() {
                    base.coming.apply(step);
                }
                if !last || base.here {
                    return Ok(());
                }
                base.contents = std::mem::take(&mut base.coming);
                base.here = true;
            }
            Shelf::Others => {
                for step in shelf::from_bytes(bytes).unwrap_or_default() {
                    upset |= others(base, step);
                }
                if !upset {
                    return Ok(());
                }
            }
        }
    }
    if upset {
        // Another page made the database anew, or away: nothing here goes on with it.
        let (all, live) = {
            let p = page.borrow();
            let all = p.idb.bases.get(name).map(|b| b.connections.clone());
            let live = p.idb.live.iter().copied();
            let of = |d: &At| p.idb_deal(*d).is_ok_and(|d| d.base == name);
            (all.unwrap_or_default(), live.filter(of).collect::<Vec<_>>())
        };
        let version = page.borrow().base_contents(name).map(|c| c.version);
        for deal in live {
            let error = error_value(ctx, ("AbortError", "the database was changed"))?;
            give_up_only(page, deal);
            give_up(ctx, page, deal, error);
        }
        for db in all {
            let old = page.borrow().idb_db(db).map_or(0, |d| d.version);
            let new = version.filter(|v| *v > 0);
            let event = versions(page, "versionchange", old, new);
            tell(ctx, page, db, event)?;
            close(ctx, page, db);
        }
    }
    poke(ctx, page, name.to_owned());
    Ok(())
}

/// Forget what a transaction did, since the database is another now.
fn give_up_only(page: &Shared, deal: At) {
    if let Ok(d) = page.borrow_mut().idb_deal_mut(deal) {
        d.undo.clear();
        d.before = None;
    }
}

/// Another page did this. What this page did since is not undone by it, because the other's
/// came first. Returns whether the database is another now.
fn others(base: &mut Base, step: Step) -> bool {
    let mut waiting = base.waiting.iter();
    let own = match &step {
        Step::Put { store, key, .. } | Step::Take { store, key } => {
            let one = (*store, key.clone());
            waiting.any(|o| o.all || o.cleared.contains(store) || o.touched.contains(&one))
        }
        Step::Clear { .. } | Step::Shape { .. } | Step::Gone => waiting.any(|o| o.all),
    };
    if own {
        return false;
    }
    match step {
        Step::Shape { version, .. } if version == base.contents.version => {
            // Only the keys that are made next are others.
            let mut new = Contents::default();
            new.apply(step);
            for store in new.shape.stores.values() {
                if let Some(s) = base.contents.shape.store_mut(store.id) {
                    s.next = s.next.max(store.next);
                }
            }
            false
        }
        Step::Clear { store } => {
            let touched = |k: &Key| {
                let one = (store, k.clone());
                base.waiting.iter().any(|o| o.touched.contains(&one))
            };
            let gone: Vec<Key> = base.contents.keys(store);
            let gone: Vec<Key> = gone.into_iter().filter(|k| !touched(k)).collect();
            for key in gone {
                base.contents.take(store, &key);
            }
            false
        }
        Step::Shape { .. } | Step::Gone => {
            base.contents.apply(step);
            true
        }
        step => {
            base.contents.apply(step);
            false
        }
    }
}
