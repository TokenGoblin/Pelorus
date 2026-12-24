//! `indexedDB` (Indexed Database API 3.0): databases that a site's scripts keep.
//!
//! The window has them for as long as it is open, by the same rule as for the rest of what
//! sites keep (ADR 084), and a page that opens one gets all of it. Script is answered from
//! that copy ([`data`]). What a transaction did goes to the window when it is over, and the
//! window tells other pages that have the database open.
//!
//! Transactions of a page go one after the other when they touch the same stores and one of
//! them writes. Every request is a task of its own, and so is the end of a transaction: it
//! is over when nothing is asked of it by then.

mod data;
mod flow;
mod keys;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::{Context, JsError, JsResult, JsValue, js_string};
use px_websec::shelf::MAX_NAME_BYTES;

use super::host::{
    self, DOMStringList, IDBCursor, IDBCursorDirection, IDBCursorWithValue, IDBDatabase,
    IDBFactory, IDBIndex, IDBIndexParameters, IDBKeyRange, IDBObjectStore, IDBOpenDBRequest,
    IDBRequest, IDBRequestReadyState, IDBTransaction, IDBTransactionMode, rt,
};
use super::things::Thing;
use super::{H, Key as At, Kind, Page, R, boa, clone, dom, from_key, key, parcel};
use data::{Contents, From, Key, Path, Range, Record, Shape, Way};

/// What script has of a database.
pub(crate) enum Piece {
    Request(Request),
    Database(Database),
    Deal(Box<Deal>),
    Store(StoreOf),
    Index(IndexOf),
    Range(Range),
    Cursor(Box<Cursor>),
    Words(Vec<String>),
}

impl Piece {
    pub fn interface(&self) -> &'static str {
        match self {
            Piece::Request(r) if r.opens => "IDBOpenDBRequest",
            Piece::Request(_) => "IDBRequest",
            Piece::Database(_) => "IDBDatabase",
            Piece::Deal(_) => "IDBTransaction",
            Piece::Store(_) => "IDBObjectStore",
            Piece::Index(_) => "IDBIndex",
            Piece::Range(_) => "IDBKeyRange",
            Piece::Cursor(c) if c.values => "IDBCursorWithValue",
            Piece::Cursor(_) => "IDBCursor",
            Piece::Words(_) => "DOMStringList",
        }
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        let mut value = |v: &rt::ScriptValue| super::things::value_held(v, held);
        match self {
            Piece::Request(r) => {
                value(&r.result);
                value(&r.error);
            }
            Piece::Deal(d) => value(&d.error),
            Piece::Cursor(c) => c.value.iter().for_each(value),
            _ => {}
        }
    }
}

/// An `IDBRequest`.
pub(crate) struct Request {
    /// It is for a database to be opened or deleted.
    opens: bool,
    /// What it is asked of, and its interface.
    source: Option<(At, &'static str)>,
    deal: Option<At>,
    done: bool,
    result: rt::ScriptValue,
    error: rt::ScriptValue,
}

/// An `IDBDatabase`: a page's connection to one.
pub(crate) struct Database {
    name: String,
    version: u64,
    /// It is to be closed once its transactions are over.
    closed: bool,
}

/// An `IDBTransaction`.
pub(crate) struct Deal {
    base: String,
    db: At,
    /// The names of its stores. One that changes the database has all.
    scope: BTreeSet<String>,
    mode: IDBTransactionMode,
    over: bool,
    /// Script said that nothing more comes.
    closing: bool,
    /// A task will go on with it.
    coming: bool,
    queue: VecDeque<Wanted>,
    error: rt::ScriptValue,
    /// The request that opens the database, when this makes it what it is to be.
    opening: Option<At>,
    /// The objects for its stores and their indexes.
    objects: HashMap<u32, At>,
    /// Its cursors, with their requests.
    cursors: Vec<(At, At)>,
    /// How everything was, for one that changes the database.
    before: Option<Box<Contents>>,
    undo: Vec<Undo>,
    /// What the window is to be told.
    shaped: bool,
    cleared: BTreeSet<u32>,
    touched: BTreeSet<(u32, Key)>,
}

enum Undo {
    Record(u32, Key, Option<Record>),
    Next(u32, u64),
}

/// Something to be done in a transaction, and the request that is told.
struct Wanted {
    request: Option<At>,
    op: Op,
}

enum Op {
    Put(Box<Put>),
    Delete(u32, Range),
    Clear(u32),
    /// The first record there, its value or its key.
    Get(From, Range, bool),
    /// So many of them.
    All(From, Range, bool, usize),
    Count(From, Range),
    Cursor(At),
    /// Fill an index with what is there.
    Fill(u32, u32),
    /// What was in a store or an index that is no more goes too.
    DropStore(u32),
    DropIndex(u32, u32),
}

struct Put {
    store: u32,
    key: Option<Key>,
    record: Record,
    /// Only if there is none with that key.
    add: bool,
    /// Where the key that is made goes in the value.
    inject: Option<String>,
}

/// An `IDBObjectStore`, and an `IDBIndex`.
#[derive(Clone)]
pub(crate) struct StoreOf {
    deal: At,
    id: u32,
    name: String,
}

pub(crate) struct IndexOf {
    store: At,
    of: StoreOf,
    id: u32,
    name: String,
    index: data::Index,
}

pub(crate) struct Cursor {
    from: From,
    range: Range,
    way: Way,
    values: bool,
    deal: At,
    source: (At, &'static str),
    request: At,
    at: Option<data::Place>,
    /// Where it was told to go on, and how many steps that is.
    to: Option<(Key, Option<Key>)>,
    steps: u32,
    /// Whether it is somewhere, and script may ask for more.
    got: bool,
    bytes: Option<Arc<[u8]>>,
    value: Option<rt::ScriptValue>,
}

/// What a page has of databases.
#[derive(Default)]
pub(crate) struct Idb {
    bases: HashMap<String, Base>,
    /// The transactions that are not over, oldest first.
    live: Vec<At>,
    /// Databases that somebody waits for, for tasks that see to it.
    pokes: VecDeque<String>,
    /// What an end is to be told of: a transaction that was given up, and what it had been
    /// asked.
    ended: VecDeque<(At, Vec<At>)>,
}

#[derive(Default)]
struct Base {
    /// The copy is here, or it was asked for.
    here: bool,
    asked: bool,
    coming: Contents,
    contents: Contents,
    opens: VecDeque<Opening>,
    /// The first of those is being seen to.
    busy: bool,
    /// The other connections were told that the first wants to change the database, and it
    /// that they are in its way.
    told: bool,
    blocked: bool,
    connections: Vec<At>,
    /// What went to the window and has not had its turn.
    waiting: VecDeque<Own>,
}

struct Opening {
    request: At,
    /// The version that is wanted; `None` in it for whatever there is.
    what: Option<Option<u64>>,
}

struct Own {
    all: bool,
    cleared: BTreeSet<u32>,
    touched: BTreeSet<(u32, Key)>,
}

/// What another page did, or everything ([`crate::Host::shelf`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    /// All that is in a database, for one that opens it.
    Whole,
    /// What another page did to one.
    Others,
    /// The oldest of what this page did had its turn.
    Yours,
}

// -- errors --------------------------------------------------------------------

fn raise(ctx: &mut Context, name: &str, why: &str) -> JsError {
    boa::dom_exception(ctx, name, why)
}

fn no_key(ctx: &mut Context) -> JsError {
    raise(ctx, "DataError", "that is no key")
}

/// A value, held until nobody has it.
fn hold_value(ctx: &Context, v: &JsValue) -> JsResult<rt::ScriptValue> {
    Ok(if v.is_undefined() {
        rt::ScriptValue::Undefined
    } else {
        rt::ScriptValue::Object(rt::ObjectHandle(boa::keep(ctx, v)?))
    })
}

fn platform(at: At, interface: &'static str) -> rt::ScriptValue {
    rt::ScriptValue::Platform(at.0, at.1, interface)
}

fn cursor_of(at: At, values: bool) -> rt::ScriptValue {
    let with = if values {
        "IDBCursorWithValue"
    } else {
        "IDBCursor"
    };
    platform(at, with)
}

// -- finding things -------------------------------------------------------------

macro_rules! finds {
    ($of:ident, $mut_of:ident, $kind:ident, $what:ty) => {
        fn $of(&self, at: At) -> R<&$what> {
            match self.things.get(at) {
                Some(Thing::Idb(p)) => match &**p {
                    Piece::$kind(x) => Ok(x),
                    _ => Err(rt::HostError::Stale),
                },
                _ => Err(rt::HostError::Stale),
            }
        }

        #[allow(dead_code, reason = "not every kind changes")]
        fn $mut_of(&mut self, at: At) -> R<&mut $what> {
            match self.things.get_mut(at) {
                Some(Thing::Idb(p)) => match &mut **p {
                    Piece::$kind(x) => Ok(x),
                    _ => Err(rt::HostError::Stale),
                },
                _ => Err(rt::HostError::Stale),
            }
        }
    };
}

impl Page {
    finds!(idb_request, idb_request_mut, Request, Request);
    finds!(idb_db, idb_db_mut, Database, Database);
    finds!(idb_deal, idb_deal_mut, Deal, Deal);
    finds!(idb_store, idb_store_mut, Store, StoreOf);
    finds!(idb_index, idb_index_mut, Index, IndexOf);
    finds!(idb_range, idb_range_mut, Range, Range);
    finds!(idb_cursor, idb_cursor_mut, Cursor, Cursor);

    fn idb_add(&mut self, piece: Piece) -> At {
        self.things.add(Thing::Idb(Box::new(piece)))
    }

    /// What an event at one of these is told on its way up.
    pub(super) fn idb_way_up(&self, at: At) -> Vec<At> {
        let mut way = vec![at];
        if let Ok(r) = self.idb_request(at) {
            way.extend(r.deal);
        }
        let deal = way.last().and_then(|d| self.idb_deal(*d).ok());
        way.extend(deal.map(|d| d.db));
        way
    }

    fn base_contents(&self, base: &str) -> Option<&Contents> {
        self.idb.bases.get(base).map(|b| &b.contents)
    }

    fn contents_of(&self, deal: At) -> R<&Contents> {
        let deal = self.idb_deal(deal)?;
        self.base_contents(&deal.base).ok_or(rt::HostError::Stale)
    }

    fn word_list(&mut self, all: Vec<String>) -> At {
        self.idb_add(Piece::Words(all))
    }

    /// A transaction that things can still be asked of.
    fn open_deal(&self, at: At) -> R<&Deal> {
        match self.idb_deal(at) {
            Ok(d) if !d.over && !d.closing => Ok(d),
            _ => dom("TransactionInactiveError", "the transaction is over"),
        }
    }

    /// The transaction that may change how a database is made.
    fn changing(&self, db: At) -> R<At> {
        let all = self.idb.live.iter().copied();
        let mut all = all.filter(|d| {
            let deal = self.idb_deal(*d);
            deal.is_ok_and(|d| d.db == db && d.mode == IDBTransactionMode::Versionchange)
        });
        match all.next() {
            Some(d) => self.open_deal(d).map(|_| d),
            None => dom("InvalidStateError", "that is only for `upgradeneeded`"),
        }
    }

    /// A store that is still there, of a transaction that goes on.
    fn live_store(&self, at: At) -> R<(StoreOf, &data::Store)> {
        let of = self.idb_store(at)?.clone();
        let shape = &self.contents_of(of.deal)?.shape;
        let Some(store) = shape.store(of.id) else {
            return dom("InvalidStateError", "the store was deleted");
        };
        self.open_deal(of.deal)?;
        Ok((of, store))
    }

    fn may_write(&self, deal: At) -> R<()> {
        if self.open_deal(deal)?.mode == IDBTransactionMode::Readonly {
            return dom("ReadOnlyError", "the transaction only reads");
        }
        Ok(())
    }

    /// The object of a transaction for one of its stores.
    fn store_object(&mut self, deal: At, id: u32, name: &str) -> R<At> {
        let had = self.idb_deal(deal)?.objects.get(&id).copied();
        if let Some(at) = had.filter(|at| self.idb_store(*at).is_ok()) {
            return Ok(at);
        }
        let name = name.to_owned();
        let at = self.idb_add(Piece::Store(StoreOf { deal, id, name }));
        self.idb_deal_mut(deal)?.objects.insert(id, at);
        Ok(at)
    }
}

impl Page {
    /// The object of a transaction for an index of one of its stores.
    fn index_object(&mut self, store: At, of: &StoreOf, name: String, index: data::Index) -> R<At> {
        let id = index.id;
        let had = self.idb_deal(of.deal)?.objects.get(&id).copied();
        if let Some(at) = had.filter(|at| self.idb_index(*at).is_ok()) {
            return Ok(at);
        }
        let deal = of.deal;
        let of = of.clone();
        let at = self.idb_add(Piece::Index(IndexOf {
            store,
            of,
            id,
            name,
            index,
        }));
        self.idb_deal_mut(deal)?.objects.insert(id, at);
        Ok(at)
    }
}

fn fail<T>(ctx: &mut Context, r: R<T>) -> JsResult<T> {
    r.map_err(|e| boa::host_error(ctx, e))
}

/// The range that script asks for: one, a key, or with `all` everything.
fn range_of(ctx: &mut Context, page: &Shared, v: &JsValue, all: bool) -> JsResult<Range> {
    if all && v.is_null_or_undefined() {
        return Ok(Range::default());
    }
    if let Some(at) = boa::handle_of::<Page>(ctx, v, "IDBKeyRange")? {
        let range = page.borrow().idb_range(at).cloned();
        return fail(ctx, range);
    }
    match keys::key_of(ctx, v)? {
        Some(key) => Ok(Range::only(key)),
        None => Err(no_key(ctx)),
    }
}

type Shared = Rc<RefCell<Page>>;

/// Ask something of a transaction.
fn ask(
    ctx: &mut Context,
    page: &Shared,
    deal: At,
    source: (At, &'static str),
    op: Op,
) -> JsResult<H<IDBRequest>> {
    let (request, cursor) = {
        let mut p = page.borrow_mut();
        let request = p.idb_add(Piece::Request(Request {
            opens: false,
            source: Some(source),
            deal: Some(deal),
            done: false,
            result: rt::ScriptValue::Undefined,
            error: rt::ScriptValue::Null,
        }));
        let mut cursor = None;
        if let Op::Cursor(at) = op
            && let Ok(c) = p.idb_cursor_mut(at)
        {
            c.request = request;
            cursor = Some((at, c.values));
        }
        if let Ok(d) = p.idb_deal_mut(deal) {
            d.cursors.extend(cursor.map(|(at, _)| (request, at)));
            let request = Some(request);
            d.queue.push_back(Wanted { request, op });
        }
        (request, cursor)
    };
    if let Some((at, values)) = cursor {
        // It goes on with the request, also when script knows only of that.
        let object = boa::platform_value::<Page>(ctx, cursor_of(at, values))?;
        let id = boa::keep(ctx, &object)?;
        page.borrow_mut().busy.insert(at, id);
    }
    super::hold(ctx, page, request)?;
    flow::go_on(ctx, page, deal);
    Ok(from_key(request))
}

/// Something of a transaction that nobody is told of.
fn ask_quietly(ctx: &mut Context, page: &Shared, deal: At, op: Op) {
    if let Ok(d) = page.borrow_mut().idb_deal_mut(deal) {
        d.queue.push_back(Wanted { request: None, op });
    }
    flow::go_on(ctx, page, deal);
}

// -- `indexedDB` ------------------------------------------------------------------

/// `indexedDB.open(name, version)`, and `deleteDatabase(name)` without `version`.
pub(super) fn open(
    ctx: &mut Context,
    page: &Shared,
    name: String,
    version: Option<&JsValue>,
) -> JsResult<H<IDBOpenDBRequest>> {
    let what = match version {
        None => None,
        Some(v) if v.is_undefined() => Some(None),
        Some(v) => {
            let n = v.to_number(ctx)?.trunc();
            if !(1.0..=9_007_199_254_740_991.0).contains(&n) {
                let e = boa_engine::JsNativeError::typ().with_message("that is no version");
                return Err(e.into());
            }
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "it is a whole number in that range"
            )]
            Some(Some(n as u64))
        }
    };
    if page.borrow().stores.is_none() {
        return Err(raise(
            ctx,
            "SecurityError",
            "a page like this one has no storage",
        ));
    }
    let request = {
        let mut p = page.borrow_mut();
        let request = p.idb_add(Piece::Request(Request {
            opens: true,
            source: None,
            deal: None,
            done: false,
            result: rt::ScriptValue::Undefined,
            error: rt::ScriptValue::Null,
        }));
        let base = p.idb.bases.entry(name.clone()).or_default();
        base.opens.push_back(Opening { request, what });
        if name.len() <= MAX_NAME_BYTES && !base.asked {
            base.asked = true;
            p.ask(super::Ask::Shelf { name: name.clone() });
        }
        request
    };
    super::hold(ctx, page, request)?;
    flow::poke(ctx, page, name);
    Ok(from_key(request))
}

/// `indexedDB.cmp(first, second)`.
pub(super) fn compare(ctx: &mut Context, first: &JsValue, second: &JsValue) -> JsResult<i16> {
    let (a, b) = (keys::key_of(ctx, first)?, keys::key_of(ctx, second)?);
    match (a, b) {
        (Some(a), Some(b)) => Ok(a.cmp(&b) as i16),
        _ => Err(no_key(ctx)),
    }
}

// -- a database ---------------------------------------------------------------------

/// The names in a list, or a name alone.
fn names_in(ctx: &mut Context, v: &JsValue) -> JsResult<BTreeSet<String>> {
    let mut all = BTreeSet::new();
    let Some(list) = v.as_object() else {
        all.insert(v.to_string(ctx)?.to_std_string_lossy());
        return Ok(all);
    };
    for i in 0..list.get(js_string!("length"), ctx)?.to_length(ctx)? {
        let name = list.get(i, ctx)?;
        all.insert(name.to_string(ctx)?.to_std_string_lossy());
    }
    Ok(all)
}

/// `db.transaction(names, mode)`.
pub(super) fn transaction(
    ctx: &mut Context,
    page: &Shared,
    db: H<IDBDatabase>,
    names: &JsValue,
    mode: IDBTransactionMode,
) -> JsResult<H<IDBTransaction>> {
    let db = key(db);
    let scope = names_in(ctx, names)?;
    let checked = (|| {
        let p = page.borrow();
        let of = p.idb_db(db)?;
        let shape = p.base_contents(&of.name).map(|c| &c.shape);
        if of.closed || p.changing(db).is_ok() {
            return dom("InvalidStateError", "the database is closed or being made");
        }
        if let Some(no) = scope
            .iter()
            .find(|n| shape.is_none_or(|s| !s.stores.contains_key(*n)))
        {
            return dom("NotFoundError", &format!("there is no store named {no:?}"));
        }
        if scope.is_empty() {
            return dom("InvalidAccessError", "a transaction needs a store");
        }
        Ok(of.name.clone())
    })();
    let base = fail(ctx, checked)?;
    if mode == IDBTransactionMode::Versionchange {
        let e = boa_engine::JsNativeError::typ().with_message("that mode is not to be had");
        return Err(e.into());
    }
    let deal = flow::begin(ctx, page, (db, base), scope, mode)?;
    Ok(from_key(deal))
}

/// `db.close()`.
pub(super) fn close(ctx: &mut Context, page: &Shared, db: H<IDBDatabase>) {
    flow::close(ctx, page, key(db));
}

/// `db.createObjectStore(name, { keyPath, autoIncrement })`.
pub(super) fn create_store(
    ctx: &mut Context,
    page: &Shared,
    db: H<IDBDatabase>,
    name: String,
    options: &JsValue,
) -> JsResult<H<IDBObjectStore>> {
    let db = key(db);
    let deal = page.borrow().changing(db);
    let deal = fail(ctx, deal)?;
    let (mut path, mut auto) = (JsValue::null(), false);
    if let Some(o) = options.as_object() {
        path = o.get(js_string!("keyPath"), ctx)?;
        auto = o.get(js_string!("autoIncrement"), ctx)?.to_boolean();
    }
    let path = if path.is_null_or_undefined() {
        None
    } else {
        match keys::path_of(ctx, &path)? {
            Some(p) => Some(p),
            None => return Err(raise(ctx, "SyntaxError", "that is no key path")),
        }
    };
    let made = (|| {
        let mut p = page.borrow_mut();
        let base = p.idb_deal(deal)?.base.clone();
        let base = p.idb.bases.get_mut(&base).ok_or(rt::HostError::Stale)?;
        let shape = &mut base.contents.shape;
        if shape.stores.contains_key(&name) {
            return dom("ConstraintError", "there is a store of that name");
        }
        let whole = matches!(&path, Some(Path::One(p)) if p.is_empty());
        if auto && (whole || matches!(path, Some(Path::Many(_)))) {
            return dom(
                "InvalidAccessError",
                "a key that is made has no place there",
            );
        }
        let id = shape.new_id();
        let store = data::Store {
            id,
            path,
            auto,
            next: 1,
            indexes: std::collections::BTreeMap::new(),
        };
        shape.stores.insert(name.clone(), store);
        p.store_object(deal, id, &name)
    })();
    Ok(from_key(fail(ctx, made)?))
}

/// `db.deleteObjectStore(name)`.
pub(super) fn delete_store(
    ctx: &mut Context,
    page: &Shared,
    db: H<IDBDatabase>,
    name: &str,
) -> JsResult<()> {
    let gone = (|| {
        let mut p = page.borrow_mut();
        let deal = p.changing(key(db))?;
        let base = p.idb_deal(deal)?.base.clone();
        let base = p.idb.bases.get_mut(&base).ok_or(rt::HostError::Stale)?;
        match base.contents.shape.stores.remove(name) {
            Some(store) => Ok((deal, store.id)),
            None => dom("NotFoundError", "there is no store of that name"),
        }
    })();
    let (deal, id) = fail(ctx, gone)?;
    ask_quietly(ctx, page, deal, Op::DropStore(id));
    Ok(())
}

// -- a transaction --------------------------------------------------------------------

/// `transaction.commit()`.
pub(super) fn commit(ctx: &mut Context, page: &Shared, deal: H<IDBTransaction>) -> JsResult<()> {
    let deal = key(deal);
    match page.borrow_mut().idb_deal_mut(deal) {
        Ok(d) if !d.over && !d.closing => d.closing = true,
        _ => return Err(raise(ctx, "InvalidStateError", "the transaction is over")),
    }
    Ok(())
}

/// `transaction.abort()`.
pub(super) fn abort(ctx: &mut Context, page: &Shared, deal: H<IDBTransaction>) -> JsResult<()> {
    let deal = key(deal);
    let over = page.borrow().idb_deal(deal).map(|d| d.over);
    if over.unwrap_or(true) {
        return Err(raise(ctx, "InvalidStateError", "the transaction is over"));
    }
    flow::give_up(ctx, page, deal, rt::ScriptValue::Null);
    Ok(())
}

// -- a store ----------------------------------------------------------------------------

/// `store.put(value, key)` and `store.add(value, key)`.
pub(super) fn put(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBObjectStore>,
    value: &JsValue,
    given: &JsValue,
    add: bool,
) -> JsResult<H<IDBRequest>> {
    let at = key(at);
    let given = (!given.is_undefined()).then_some(given);
    put_in(ctx, page, at, (at, "IDBObjectStore"), value, given, add)
}

fn put_in(
    ctx: &mut Context,
    page: &Shared,
    store: At,
    source: (At, &'static str),
    value: &JsValue,
    given: Option<&JsValue>,
    add: bool,
) -> JsResult<H<IDBRequest>> {
    let found = (|| {
        let p = page.borrow();
        let (of, store) = p.live_store(store)?;
        p.may_write(of.deal)?;
        Ok((of, store.clone()))
    })();
    let (of, store) = fail(ctx, found)?;
    // With a path the key is in the value, and without one it is not.
    let nowhere = store.path.is_none() && !store.auto && given.is_none();
    if nowhere || (store.path.is_some() && given.is_some()) {
        return Err(raise(ctx, "DataError", "the key is to be in one place"));
    }
    let value = clone::send(ctx, page, value, &[])?.value;
    let mut key = None;
    if let Some(given) = given {
        key = keys::key_of(ctx, given)?;
        if key.is_none() {
            return Err(no_key(ctx));
        }
    }
    let mut inject = None;
    if let Some(path) = &store.path {
        match keys::keys_in(ctx, &value, path, false)? {
            Ok(mut all) => key = all.pop(),
            Err(()) => return Err(no_key(ctx)),
        }
        if key.is_none() {
            let Path::One(path) = path else {
                return Err(no_key(ctx));
            };
            if !store.auto || !keys::has_room(ctx, &value, path)? {
                return Err(no_key(ctx));
            }
            inject = Some(path.clone());
        }
    }
    let record = Record {
        value: parcel::wrap_up(ctx, page, &value, &[], px_websec::parcel::MOST_BYTES)?.into(),
        by: keys_for(ctx, &value, &store)?,
    };
    let put = Put {
        store: of.id,
        key,
        record,
        add,
        inject,
    };
    ask(ctx, page, of.deal, source, Op::Put(Box::new(put)))
}

/// By which keys the indexes of a store have a value.
fn keys_for(ctx: &mut Context, value: &JsValue, store: &data::Store) -> JsResult<Vec<(u32, Key)>> {
    let mut by = Vec::new();
    for index in store.indexes.values() {
        // What is no key is not in the index.
        if let Ok(all) = keys::keys_in(ctx, value, &index.path, index.multi)? {
            by.extend(all.into_iter().map(|k| (index.id, k)));
        }
    }
    Ok(by)
}

/// `store.delete(query)`.
pub(super) fn delete(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBObjectStore>,
    query: &JsValue,
) -> JsResult<H<IDBRequest>> {
    let at = key(at);
    let of = writable(ctx, page, at)?;
    let range = range_of(ctx, page, query, false)?;
    let op = Op::Delete(of.id, range);
    ask(ctx, page, of.deal, (at, "IDBObjectStore"), op)
}

/// `store.clear()`.
pub(super) fn clear(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBObjectStore>,
) -> JsResult<H<IDBRequest>> {
    let at = key(at);
    let of = writable(ctx, page, at)?;
    let op = Op::Clear(of.id);
    ask(ctx, page, of.deal, (at, "IDBObjectStore"), op)
}

fn writable(ctx: &mut Context, page: &Shared, at: At) -> JsResult<StoreOf> {
    let found = (|| {
        let p = page.borrow();
        let of = p.live_store(at)?.0;
        p.may_write(of.deal)?;
        Ok(of)
    })();
    fail(ctx, found)
}

/// What can be read: a store or an index, by its object.
#[derive(Clone, Copy)]
pub(super) enum Source {
    Store(At),
    Index(At),
}

impl Source {
    fn named(self) -> (At, &'static str) {
        match self {
            Source::Store(at) => (at, "IDBObjectStore"),
            Source::Index(at) => (at, "IDBIndex"),
        }
    }
}

pub(super) fn of_store(at: H<IDBObjectStore>) -> Source {
    Source::Store(key(at))
}

pub(super) fn of_index(at: H<IDBIndex>) -> Source {
    Source::Index(key(at))
}

/// What is asked for of a store or an index.
#[derive(Clone, Copy)]
pub(super) enum Read {
    Value,
    Key,
    Values(Option<u32>),
    Keys(Option<u32>),
    Count,
    Cursor(IDBCursorDirection, bool),
}

/// `get`, `getKey`, `getAll`, `getAllKeys`, `count`, `openCursor` and `openKeyCursor`.
pub(super) fn read(
    ctx: &mut Context,
    page: &Shared,
    of: Source,
    query: &JsValue,
    what: Read,
) -> JsResult<H<IDBRequest>> {
    let source = of.named();
    let found = (|| {
        let p = page.borrow();
        let (store, index) = match of {
            Source::Store(at) => (at, None),
            Source::Index(at) => {
                let i = p.idb_index(at)?;
                (i.store, Some((i.of.clone(), i.id)))
            }
        };
        let Some((of, id)) = index else {
            let of = p.live_store(store)?.0;
            let from = From {
                store: of.id,
                index: None,
            };
            return Ok((of.deal, from));
        };
        let shape = &p.contents_of(of.deal)?.shape;
        let there = shape.store(of.id);
        if there.is_none_or(|s| s.indexes.values().all(|i| i.id != id)) {
            return dom("InvalidStateError", "the index was deleted");
        }
        p.open_deal(of.deal)?;
        let from = From {
            store: of.id,
            index: Some(id),
        };
        Ok((of.deal, from))
    })();
    let (deal, from) = fail(ctx, found)?;
    let range = range_of(ctx, page, query, !matches!(what, Read::Value | Read::Key))?;
    let most = |n: Option<u32>| match n {
        None | Some(0) => usize::MAX,
        Some(n) => n as usize,
    };
    let op = match what {
        Read::Value => Op::Get(from, range, true),
        Read::Key => Op::Get(from, range, false),
        Read::Values(n) => Op::All(from, range, true, most(n)),
        Read::Keys(n) => Op::All(from, range, false, most(n)),
        Read::Count => Op::Count(from, range),
        Read::Cursor(way, values) => {
            let way = Way {
                back: matches!(
                    way,
                    IDBCursorDirection::Prev | IDBCursorDirection::Prevunique
                ),
                once: matches!(
                    way,
                    IDBCursorDirection::Nextunique | IDBCursorDirection::Prevunique
                ),
            };
            let mut p = page.borrow_mut();
            Op::Cursor(p.idb_add(Piece::Cursor(Box::new(Cursor {
                from,
                range,
                way,
                values,
                deal,
                source,
                request: source.0,
                at: None,
                to: None,
                steps: 1,
                got: false,
                bytes: None,
                value: None,
            }))))
        }
    };
    ask(ctx, page, deal, source, op)
}

/// `store.createIndex(name, keyPath, { unique, multiEntry })`.
pub(super) fn create_index(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBObjectStore>,
    name: String,
    path: &JsValue,
    options: &IDBIndexParameters,
) -> JsResult<H<IDBIndex>> {
    let at = key(at);
    let path = keys::path_of(ctx, path)?;
    let made = (|| {
        let mut p = page.borrow_mut();
        let of = p.idb_store(at)?.clone();
        let deal = p.idb_deal(of.deal)?;
        let (db, base) = (deal.db, deal.base.clone());
        if p.changing(db)? != of.deal {
            return dom("InvalidStateError", "that is only for `upgradeneeded`");
        }
        let base = p.idb.bases.get_mut(&base).ok_or(rt::HostError::Stale)?;
        let shape = &mut base.contents.shape;
        let Some(there) = shape.store(of.id) else {
            return dom("InvalidStateError", "the store was deleted");
        };
        if there.indexes.contains_key(&name) {
            return dom("ConstraintError", "there is an index of that name");
        }
        let Some(path) = path else {
            return dom("SyntaxError", "that is no key path");
        };
        if options.multi_entry && matches!(path, Path::Many(_)) {
            return dom("InvalidAccessError", "a list of paths has one key");
        }
        let id = shape.new_id();
        let index = data::Index {
            id,
            path,
            unique: options.unique,
            multi: options.multi_entry,
        };
        if let Some(store) = shape.store_mut(of.id) {
            store.indexes.insert(name.clone(), index.clone());
        }
        let made = p.index_object(at, &of, name, index)?;
        Ok((of.deal, Op::Fill(of.id, id), made))
    })();
    let (deal, op, made) = fail(ctx, made)?;
    ask_quietly(ctx, page, deal, op);
    Ok(from_key(made))
}

// -- a cursor ----------------------------------------------------------------------------

/// A cursor that is somewhere and may be sent on, and its place.
fn ready(ctx: &mut Context, page: &Shared, at: At) -> JsResult<(At, Way, From, data::Place)> {
    let found = (|| {
        let p = page.borrow();
        let c = p.idb_cursor(at)?;
        p.open_deal(c.deal)?;
        match (&c.at, c.got) {
            (Some(place), true) => Ok((c.deal, c.way, c.from, place.clone())),
            _ => dom("InvalidStateError", "the cursor is at nothing"),
        }
    })();
    fail(ctx, found)
}

fn send_on(
    ctx: &mut Context,
    page: &Shared,
    at: At,
    steps: u32,
    to: Option<(Key, Option<Key>)>,
) -> JsResult<()> {
    let (deal, request) = {
        let mut p = page.borrow_mut();
        let sent = p.idb_cursor_mut(at).map(|c| {
            (c.got, c.steps, c.to) = (false, steps, to);
            (c.deal, c.request)
        });
        let Ok((deal, request)) = sent else {
            return Ok(());
        };
        if let Ok(r) = p.idb_request_mut(request) {
            r.done = false;
        }
        if let Ok(d) = p.idb_deal_mut(deal) {
            d.queue.push_back(Wanted {
                request: Some(request),
                op: Op::Cursor(at),
            });
        }
        (deal, request)
    };
    super::hold(ctx, page, request)?;
    flow::go_on(ctx, page, deal);
    Ok(())
}

/// `cursor.advance(count)`.
pub(super) fn advance(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBCursor>,
    count: u32,
) -> JsResult<()> {
    if count == 0 {
        let e = boa_engine::JsNativeError::typ().with_message("that is nowhere");
        return Err(e.into());
    }
    ready(ctx, page, key(at))?;
    send_on(ctx, page, key(at), count, None)
}

/// `cursor.continue(key)`, and `cursor.continuePrimaryKey(key, primaryKey)`.
pub(super) fn go_on(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBCursor>,
    to: &JsValue,
    primary: Option<&JsValue>,
) -> JsResult<()> {
    let at = key(at);
    let (_, way, from, place) = ready(ctx, page, at)?;
    if primary.is_some() && (from.index.is_none() || way.once) {
        return Err(raise(
            ctx,
            "InvalidAccessError",
            "that cursor has only one key",
        ));
    }
    if primary.is_none() && to.is_undefined() {
        return send_on(ctx, page, at, 1, None);
    }
    let Some(to) = keys::key_of(ctx, to)? else {
        return Err(no_key(ctx));
    };
    let mut then = None;
    if let Some(p) = primary {
        then = keys::key_of(ctx, p)?;
        if then.is_none() {
            return Err(no_key(ctx));
        }
    }
    let goal = (to, then.clone().unwrap_or_default());
    let here = (place.0, if then.is_some() { place.1 } else { Key::new() });
    if goal == here || (goal < here) != way.back {
        return Err(raise(
            ctx,
            "DataError",
            "the cursor is there or past it already",
        ));
    }
    send_on(ctx, page, at, 1, Some((goal.0, then)))
}

/// The store that a cursor goes through, for something to be written there.
fn store_under(ctx: &mut Context, page: &Shared, at: At) -> JsResult<(At, data::Place)> {
    let (deal, _, from, place) = ready(ctx, page, at)?;
    let store = (|| {
        let mut p = page.borrow_mut();
        p.may_write(deal)?;
        if !p.idb_cursor(at)?.values {
            return dom("InvalidStateError", "the cursor has only keys");
        }
        let shape = &p.contents_of(deal)?.shape;
        let name = shape.stores.iter().find(|(_, s)| s.id == from.store);
        let Some(name) = name.map(|(n, _)| n.clone()) else {
            return dom("InvalidStateError", "the store was deleted");
        };
        p.store_object(deal, from.store, &name)
    })();
    Ok((fail(ctx, store)?, place))
}

/// `cursor.update(value)`.
pub(super) fn update(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBCursor>,
    value: &JsValue,
) -> JsResult<H<IDBRequest>> {
    let at = key(at);
    let (store, place) = store_under(ctx, page, at)?;
    let path = page.borrow().live_store(store).map(|(_, s)| s.path.clone());
    let path = fail(ctx, path)?;
    let source = (at, "IDBCursorWithValue");
    let Some(path) = path else {
        let given = keys::value_of(ctx, &place.1)?;
        return put_in(ctx, page, store, source, value, Some(&given), false);
    };
    let copy = clone::send(ctx, page, value, &[])?.value;
    let own = keys::keys_in(ctx, &copy, &path, false)?;
    if own.ok().and_then(|mut k| k.pop()) != Some(place.1) {
        return Err(raise(ctx, "DataError", "the record is to keep its key"));
    }
    put_in(ctx, page, store, source, &copy, None, false)
}

/// `cursor.delete()`.
pub(super) fn delete_here(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBCursor>,
) -> JsResult<H<IDBRequest>> {
    let at = key(at);
    let (store, place) = store_under(ctx, page, at)?;
    let of = page.borrow().idb_store(store).cloned();
    let of = fail(ctx, of)?;
    let op = Op::Delete(of.id, Range::only(place.1));
    ask(ctx, page, of.deal, (at, "IDBCursorWithValue"), op)
}

/// `cursor.value`.
pub(super) fn cursor_value(ctx: &mut Context, page: &Shared, at: At) -> JsResult<JsValue> {
    let (bytes, had) = {
        let p = page.borrow();
        let Ok(c) = p.idb_cursor(at) else {
            return Ok(JsValue::undefined());
        };
        (c.bytes.clone(), c.value.clone())
    };
    if let Some(v) = had {
        return boa::script_value(ctx, v);
    }
    let Some(bytes) = bytes else {
        return Ok(JsValue::undefined());
    };
    let value = value_in(ctx, page, &bytes)?;
    let held = hold_value(ctx, &value)?;
    if let Ok(c) = page.borrow_mut().idb_cursor_mut(at) {
        c.value = Some(held);
    }
    Ok(value)
}

/// `cursor.key` and `cursor.primaryKey`.
pub(super) fn cursor_key(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBCursor>,
    primary: bool,
) -> JsResult<JsValue> {
    let place = page.borrow().idb_cursor(key(at)).map(|c| c.at.clone());
    match place {
        Ok(Some((k, p))) => keys::value_of(ctx, if primary { &p } else { &k }),
        _ => Ok(JsValue::undefined()),
    }
}

/// A value that is kept, made anew.
fn value_in(ctx: &mut Context, page: &Shared, bytes: &[u8]) -> JsResult<JsValue> {
    match px_websec::parcel::from_bytes(bytes) {
        Some(items) => parcel::unwrap(ctx, page, &items),
        None => Ok(JsValue::undefined()),
    }
}

// -- what script reads ----------------------------------------------------------------------

/// What `request.source` and `cursor.source` are.
fn source(
    ctx: &mut Context,
    page: &Shared,
    source: Option<(At, &'static str)>,
) -> JsResult<JsValue> {
    // None once nobody has it any more.
    match source.filter(|s| page.borrow().things.get(s.0).is_some()) {
        Some((at, name)) => boa::platform_value::<Page>(ctx, platform(at, name)),
        None => Ok(JsValue::null()),
    }
}

pub(super) fn request_source(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBRequest>,
) -> JsResult<JsValue> {
    let from = page
        .borrow()
        .idb_request(key(at))
        .ok()
        .and_then(|r| r.source);
    source(ctx, page, from)
}

pub(super) fn cursor_source(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBCursor>,
) -> JsResult<JsValue> {
    let from = page.borrow().idb_cursor(key(at)).ok().map(|c| c.source);
    source(ctx, page, from)
}

/// `request.result` and `request.error`.
pub(super) fn outcome(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBRequest>,
    error: bool,
) -> JsResult<JsValue> {
    let found = (|| {
        let p = page.borrow();
        let r = p.idb_request(key(at))?;
        if !r.done {
            return dom("InvalidStateError", "the request is not finished");
        }
        Ok(if error { &r.error } else { &r.result }.clone())
    })();
    let v = fail(ctx, found)?;
    show(ctx, v)
}

fn show(ctx: &mut Context, v: rt::ScriptValue) -> JsResult<JsValue> {
    match v {
        rt::ScriptValue::Platform(..) => boa::platform_value::<Page>(ctx, v),
        v => boa::script_value(ctx, v),
    }
}

pub(super) fn deal_error(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBTransaction>,
) -> JsResult<JsValue> {
    let error = page.borrow().idb_deal(key(at)).map(|d| d.error.clone());
    let error = fail(ctx, error)?;
    show(ctx, error)
}

/// The key path of a store or an index.
pub(super) fn path(ctx: &mut Context, page: &Shared, of: Source) -> JsResult<JsValue> {
    let path = {
        let p = page.borrow();
        match of {
            Source::Index(at) => p.idb_index(at).ok().map(|i| i.index.path.clone()),
            Source::Store(at) => p.idb_store(at).ok().and_then(|of| {
                let shape = &p.contents_of(of.deal).ok()?.shape;
                shape.store(of.id)?.path.clone()
            }),
        }
    };
    Ok(keys::path_value(ctx, path.as_ref()))
}

// -- ranges ------------------------------------------------------------------------------------

/// `IDBKeyRange.bound(…)` and the others. An end is a value and whether it is outside.
pub(super) fn range(
    ctx: &mut Context,
    page: &Shared,
    lower: Option<(&JsValue, bool)>,
    upper: Option<(&JsValue, bool)>,
) -> JsResult<H<IDBKeyRange>> {
    let end = |ctx: &mut Context, v: Option<(&JsValue, bool)>| match v {
        None => Ok(None),
        Some((v, open)) => match keys::key_of(ctx, v)? {
            Some(k) => Ok(Some((k, open))),
            None => Err(no_key(ctx)),
        },
    };
    let range = Range {
        lower: end(ctx, lower)?,
        upper: end(ctx, upper)?,
    };
    if let (Some((a, ao)), Some((b, bo))) = (&range.lower, &range.upper)
        && (a > b || (a == b && (*ao || *bo)))
    {
        return Err(raise(ctx, "DataError", "nothing is in that range"));
    }
    Ok(from_key(page.borrow_mut().idb_add(Piece::Range(range))))
}

pub(super) fn range_end(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBKeyRange>,
    upper: bool,
) -> JsResult<JsValue> {
    let range = page.borrow().idb_range(key(at)).cloned();
    let range = fail(ctx, range)?;
    match if upper { range.upper } else { range.lower } {
        Some((k, _)) => keys::value_of(ctx, &k),
        None => Ok(JsValue::undefined()),
    }
}

pub(super) fn range_has(
    ctx: &mut Context,
    page: &Shared,
    at: H<IDBKeyRange>,
    v: &JsValue,
) -> JsResult<bool> {
    let Some(k) = keys::key_of(ctx, v)? else {
        return Err(no_key(ctx));
    };
    let has = page.borrow().idb_range(key(at)).map(|r| r.has(&k));
    fail(ctx, has)
}

// -- what needs no script --------------------------------------------------------------------------

impl Page {
    pub(super) fn idb_factory() -> H<IDBFactory> {
        Kind::Databases.only()
    }
}

impl host::DOMStringListHost for Page {
    fn length(&mut self, this: H<DOMStringList>) -> R<u32> {
        let all = self.words_of(this)?.len();
        Ok(u32::try_from(all).unwrap_or(u32::MAX))
    }

    fn item(&mut self, this: H<DOMStringList>, index: u32) -> R<Option<String>> {
        Ok(self.words_of(this)?.get(index as usize).cloned())
    }

    fn contains(&mut self, this: H<DOMStringList>, string: String) -> R<bool> {
        Ok(self.words_of(this)?.contains(&string))
    }
}

impl Page {
    fn words_of(&self, this: H<DOMStringList>) -> R<&Vec<String>> {
        match self.things.get(key(this)) {
            Some(Thing::Idb(p)) => match &**p {
                Piece::Words(all) => Ok(all),
                _ => Err(rt::HostError::Stale),
            },
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::IDBRequestHost for Page {
    fn transaction(&mut self, this: H<IDBRequest>) -> R<Option<H<IDBTransaction>>> {
        let deal = self.idb_request(key(this))?.deal;
        // One that is over and that nobody has any more is none.
        let deal = deal.filter(|d| self.idb_deal(*d).is_ok());
        Ok(deal.map(from_key))
    }

    fn ready_state(&mut self, this: H<IDBRequest>) -> R<IDBRequestReadyState> {
        Ok(if self.idb_request(key(this))?.done {
            IDBRequestReadyState::Done
        } else {
            IDBRequestReadyState::Pending
        })
    }
}

impl host::IDBDatabaseHost for Page {
    fn name(&mut self, this: H<IDBDatabase>) -> R<String> {
        Ok(self.idb_db(key(this))?.name.clone())
    }

    fn version(&mut self, this: H<IDBDatabase>) -> R<u64> {
        Ok(self.idb_db(key(this))?.version)
    }

    fn object_store_names(&mut self, this: H<IDBDatabase>) -> R<H<DOMStringList>> {
        let name = &self.idb_db(key(this))?.name;
        let shape = self.base_contents(name).map(|c| &c.shape);
        let all = shape.map(|s: &Shape| s.stores.keys().cloned().collect());
        let words = self.word_list(all.unwrap_or_default());
        Ok(from_key(words))
    }
}

impl host::IDBTransactionHost for Page {
    fn object_store_names(&mut self, this: H<IDBTransaction>) -> R<H<DOMStringList>> {
        let deal = self.idb_deal(key(this))?;
        let all = if deal.mode == IDBTransactionMode::Versionchange {
            let shape = self.base_contents(&deal.base).map(|c| &c.shape);
            shape
                .map(|s| s.stores.keys().cloned().collect())
                .unwrap_or_default()
        } else {
            deal.scope.iter().cloned().collect()
        };
        Ok(from_key(self.word_list(all)))
    }

    fn mode(&mut self, this: H<IDBTransaction>) -> R<IDBTransactionMode> {
        Ok(self.idb_deal(key(this))?.mode)
    }

    fn durability(&mut self, _this: H<IDBTransaction>) -> R<String> {
        Ok("default".to_owned())
    }

    fn db(&mut self, this: H<IDBTransaction>) -> R<H<IDBDatabase>> {
        Ok(from_key(self.idb_deal(key(this))?.db))
    }

    fn object_store(&mut self, this: H<IDBTransaction>, name: String) -> R<H<IDBObjectStore>> {
        let at = key(this);
        let deal = self.idb_deal(at)?;
        if deal.over {
            return dom("InvalidStateError", "the transaction is over");
        }
        let all = deal.mode == IDBTransactionMode::Versionchange;
        let known = all || deal.scope.contains(&name);
        let shape = self.base_contents(&deal.base).map(|c| &c.shape);
        let store = shape.and_then(|s| s.stores.get(&name)).filter(|_| known);
        let Some(id) = store.map(|s| s.id) else {
            return dom("NotFoundError", "the transaction has no store of that name");
        };
        Ok(from_key(self.store_object(at, id, &name)?))
    }
}

impl host::IDBObjectStoreHost for Page {
    fn name(&mut self, this: H<IDBObjectStore>) -> R<String> {
        Ok(self.idb_store(key(this))?.name.clone())
    }

    fn index_names(&mut self, this: H<IDBObjectStore>) -> R<H<DOMStringList>> {
        let of = self.idb_store(key(this))?.clone();
        let store = self.contents_of(of.deal).ok();
        let store = store.and_then(|c| c.shape.store(of.id));
        let all = store.map(|s| s.indexes.keys().cloned().collect());
        Ok(from_key(self.word_list(all.unwrap_or_default())))
    }

    fn transaction(&mut self, this: H<IDBObjectStore>) -> R<H<IDBTransaction>> {
        Ok(from_key(self.idb_store(key(this))?.deal))
    }

    fn auto_increment(&mut self, this: H<IDBObjectStore>) -> R<bool> {
        let of = self.idb_store(key(this))?;
        let shape = &self.contents_of(of.deal)?.shape;
        Ok(shape.store(of.id).is_some_and(|s| s.auto))
    }

    fn index(&mut self, this: H<IDBObjectStore>, name: String) -> R<H<IDBIndex>> {
        let at = key(this);
        let of = self.idb_store(at)?.clone();
        if self.idb_deal(of.deal).map_or(true, |d| d.over) {
            return dom("InvalidStateError", "the transaction is over");
        }
        let store = self.contents_of(of.deal)?.shape.store(of.id);
        let Some(index) = store.and_then(|s| s.indexes.get(&name)).cloned() else {
            return dom("NotFoundError", "there is no index of that name");
        };
        Ok(from_key(self.index_object(at, &of, name, index)?))
    }

    fn delete_index(&mut self, this: H<IDBObjectStore>, name: String) -> R<()> {
        let of = self.idb_store(key(this))?.clone();
        let deal = self.idb_deal(of.deal)?;
        let (db, base) = (deal.db, deal.base.clone());
        self.changing(db)?;
        let base = self.idb.bases.get_mut(&base);
        let store = base.and_then(|b| b.contents.shape.store_mut(of.id));
        let Some(index) = store.and_then(|s| s.indexes.remove(&name)) else {
            return dom("NotFoundError", "there is no index of that name");
        };
        // A task goes on with one that changes the database, or this is in one of its.
        let op = Op::DropIndex(of.id, index.id);
        let request = None;
        let deal = self.idb_deal_mut(of.deal)?;
        deal.queue.push_back(Wanted { request, op });
        Ok(())
    }
}

impl host::IDBIndexHost for Page {
    fn name(&mut self, this: H<IDBIndex>) -> R<String> {
        Ok(self.idb_index(key(this))?.name.clone())
    }

    fn object_store(&mut self, this: H<IDBIndex>) -> R<H<IDBObjectStore>> {
        let (deal, id, name) = {
            let i = self.idb_index(key(this))?;
            (i.of.deal, i.of.id, i.of.name.clone())
        };
        Ok(from_key(self.store_object(deal, id, &name)?))
    }

    fn multi_entry(&mut self, this: H<IDBIndex>) -> R<bool> {
        Ok(self.idb_index(key(this))?.index.multi)
    }

    fn unique(&mut self, this: H<IDBIndex>) -> R<bool> {
        Ok(self.idb_index(key(this))?.index.unique)
    }
}

impl host::IDBKeyRangeHost for Page {
    fn lower_open(&mut self, this: H<IDBKeyRange>) -> R<bool> {
        let range = self.idb_range(key(this))?;
        Ok(range.lower.as_ref().is_none_or(|l| l.1))
    }

    fn upper_open(&mut self, this: H<IDBKeyRange>) -> R<bool> {
        let range = self.idb_range(key(this))?;
        Ok(range.upper.as_ref().is_none_or(|u| u.1))
    }
}

impl host::IDBCursorHost for Page {
    fn direction(&mut self, this: H<IDBCursor>) -> R<IDBCursorDirection> {
        let way = self.idb_cursor(key(this))?.way;
        Ok(match (way.back, way.once) {
            (false, false) => IDBCursorDirection::Next,
            (false, true) => IDBCursorDirection::Nextunique,
            (true, false) => IDBCursorDirection::Prev,
            (true, true) => IDBCursorDirection::Prevunique,
        })
    }

    fn request(&mut self, this: H<IDBCursor>) -> R<H<IDBRequest>> {
        Ok(from_key(self.idb_cursor(key(this))?.request))
    }
}

pub(super) fn with_value(at: H<IDBCursorWithValue>) -> At {
    key(at)
}

pub(super) use flow::came;
