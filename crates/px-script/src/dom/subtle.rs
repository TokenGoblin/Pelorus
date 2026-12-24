//! `crypto.subtle` (Web Cryptography): digests, keyed digests, and keys made out of a
//! password. What it lacks is refused with a `NotSupportedError`, as the standard has it
//! for an algorithm that a browser does not know (ADR 068).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsResult, JsString, JsValue, js_string};

use super::host::{self, CryptoKey, rt};
use super::things::Thing;
use super::{H, Kind, Page, R, boa, from_key, key};
use crate::hash::{Hash, Hmac, hkdf, pbkdf2, same};

/// Most rounds of PBKDF2 asked for at once: a page waits for them.
const MOST_ROUNDS: u32 = 10_000_000;
/// Most bytes of a key that is made here or derived.
const MOST_BYTES: usize = 1 << 16;

/// What a key is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum For {
    /// HMAC.
    Signing(Hash),
    Pbkdf2,
    Hkdf,
}

impl For {
    fn name(self) -> &'static str {
        match self {
            For::Signing(_) => "HMAC",
            For::Pbkdf2 => "PBKDF2",
            For::Hkdf => "HKDF",
        }
    }

    /// What such a key may be used for.
    fn uses(self) -> &'static [&'static str] {
        match self {
            For::Signing(_) => &["sign", "verify"],
            For::Pbkdf2 | For::Hkdf => &["deriveKey", "deriveBits"],
        }
    }
}

/// A `CryptoKey`.
pub(crate) struct Secret {
    of: For,
    bytes: Arc<[u8]>,
    bits: usize,
    extractable: bool,
    uses: Vec<&'static str>,
}

/// Every use there is a word for.
const USES: [&str; 8] = [
    "encrypt",
    "decrypt",
    "sign",
    "verify",
    "deriveKey",
    "deriveBits",
    "wrapKey",
    "unwrapKey",
];

fn fail<T>(ctx: &mut Context, name: &str, message: &str) -> JsResult<T> {
    Err(boa::dom_exception(ctx, name, message))
}

fn unknown<T>(ctx: &mut Context) -> JsResult<T> {
    fail(ctx, "NotSupportedError", "that algorithm is not known here")
}

fn member(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<JsValue> {
    match of.as_object() {
        Some(o) => o.get(JsString::from(name), ctx),
        None => Ok(JsValue::undefined()),
    }
}

/// The name of an algorithm, given alone or in an object.
fn name_of(ctx: &mut Context, algorithm: &JsValue) -> JsResult<String> {
    let name = if algorithm.is_object() {
        member(ctx, algorithm, "name")?
    } else {
        algorithm.clone()
    };
    if name.is_undefined() {
        let why = "an algorithm needs a name";
        return Err(boa_engine::JsNativeError::typ().with_message(why).into());
    }
    Ok(name.to_string(ctx)?.to_std_string_lossy())
}

fn hash_of(ctx: &mut Context, algorithm: &JsValue) -> JsResult<Hash> {
    let name = name_of(ctx, algorithm)?;
    match Hash::named(&name) {
        Some(hash) => Ok(hash),
        None => unknown(ctx),
    }
}

/// The hash function that an algorithm's `hash` names.
fn inner_hash(ctx: &mut Context, algorithm: &JsValue) -> JsResult<Hash> {
    let of = member(ctx, algorithm, "hash")?;
    hash_of(ctx, &of)
}

/// What an algorithm that keys are for is, with its hash function if it has one.
fn for_of(ctx: &mut Context, algorithm: &JsValue) -> JsResult<For> {
    let name = name_of(ctx, algorithm)?;
    if name.eq_ignore_ascii_case("HMAC") {
        return Ok(For::Signing(inner_hash(ctx, algorithm)?));
    }
    let all = [For::Pbkdf2, For::Hkdf];
    let found = all
        .into_iter()
        .find(|f| f.name().eq_ignore_ascii_case(&name));
    match found {
        Some(f) => Ok(f),
        None => unknown(ctx),
    }
}

/// The bytes of a member that has to be some.
fn bytes_in(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<Vec<u8>> {
    let v = member(ctx, of, name)?;
    Ok(boa::conv_bytes(ctx, &v, "BufferSource")?.0)
}

fn given(ctx: &mut Context, bytes: Vec<u8>) -> JsResult<JsValue> {
    let buffer = boa::bytes_out(ctx, rt::Bytes(bytes), "ArrayBuffer")?;
    Ok(JsPromise::resolve(buffer, ctx)?.into())
}

/// Those of `asked` that are uses, once each; none may be one that `of` does not have.
fn uses_of(ctx: &mut Context, of: For, asked: &[String]) -> JsResult<Vec<&'static str>> {
    if let Some(odd) = asked.iter().find(|a| !USES.contains(&a.as_str())) {
        let why = format!("{odd:?} is no use of a key");
        return Err(boa_engine::JsNativeError::typ().with_message(why).into());
    }
    if asked.iter().any(|a| !of.uses().contains(&a.as_str())) {
        return fail(ctx, "SyntaxError", "such a key cannot be used for that");
    }
    let uses: Vec<_> = USES
        .into_iter()
        .filter(|u| asked.iter().any(|a| a == u))
        .collect();
    if uses.is_empty() {
        return fail(ctx, "SyntaxError", "a key has to be of some use");
    }
    Ok(uses)
}

fn keep(ctx: &mut Context, page: &Rc<RefCell<Page>>, secret: Secret) -> JsResult<JsValue> {
    let at = page
        .borrow_mut()
        .things
        .add(Thing::Secret(Box::new(secret)));
    let key = boa::wrap::<Page, CryptoKey>(ctx, "CryptoKey", from_key(at))?;
    Ok(JsPromise::resolve(key, ctx)?.into())
}

impl Page {
    fn secret(&self, this: H<CryptoKey>) -> R<&Secret> {
        match self.things.get(key(this)) {
            Some(Thing::Secret(s)) => Ok(s),
            _ => Err(rt::HostError::Stale),
        }
    }
}

/// `crypto.subtle`, which only a page that came over a safe connection has.
pub(super) fn subtle(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<JsValue> {
    let safe = host::WindowHost::is_secure_context(&mut *page.borrow_mut(), Kind::Window.only());
    if !safe.map_err(|e| boa::host_error(ctx, e))? {
        return Ok(JsValue::undefined());
    }
    boa::wrap::<Page, host::SubtleCrypto>(ctx, "SubtleCrypto", Kind::Subtle.only())
}

pub(super) fn refuse(ctx: &mut Context) -> JsResult<JsValue> {
    unknown(ctx)
}

pub(super) fn digest(ctx: &mut Context, algorithm: &JsValue, data: &[u8]) -> JsResult<JsValue> {
    let hash = hash_of(ctx, algorithm)?;
    given(ctx, hash.of(&[data]))
}

pub(super) fn import(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    data: &JsValue,
    algorithm: &JsValue,
    extractable: bool,
    asked: &[String],
) -> JsResult<JsValue> {
    let of = for_of(ctx, algorithm)?;
    let uses = uses_of(ctx, of, asked)?;
    let (bytes, extractable) = match (of, format) {
        (_, "raw") => (boa::conv_bytes(ctx, data, "BufferSource")?.0, extractable),
        (For::Signing(hash), "jwk") => {
            let bad = |ctx: &mut Context| fail(ctx, "DataError", "that is no such key");
            let mut text = |name: &str| -> JsResult<Option<String>> {
                let v = member(ctx, data, name)?;
                if v.is_undefined() {
                    return Ok(None);
                }
                Ok(Some(v.to_string(ctx)?.to_std_string_lossy()))
            };
            let (kind, bytes, alg) = (text("kty")?, text("k")?, text("alg")?);
            let fits = kind.as_deref() == Some("oct")
                && alg.is_none_or(|a| a == short_name(hash))
                && (!extractable || !matches!(text("ext")?.as_deref(), Some("false")));
            let Some(bytes) = bytes.filter(|_| fits).and_then(|k| from_url(&k)) else {
                return bad(ctx);
            };
            (bytes, extractable)
        }
        _ => return fail(ctx, "NotSupportedError", "a key cannot be read from that"),
    };
    let mut bits = bytes.len() * 8;
    if let For::Signing(_) = of {
        let asked = member(ctx, algorithm, "length")?;
        if !asked.is_undefined() {
            let n = usize::try_from(asked.to_u32(ctx)?).unwrap_or(usize::MAX);
            if n > bits || n + 8 <= bits {
                return fail(ctx, "DataError", "it is not as long as it is said to be");
            }
            bits = n;
        }
        if bits == 0 {
            return fail(ctx, "DataError", "there is no key in it");
        }
    } else if extractable {
        return fail(ctx, "SyntaxError", "such a key cannot be given back");
    }
    let secret = Secret {
        of,
        bytes: bytes.into(),
        bits,
        extractable,
        uses,
    };
    keep(ctx, page, secret)
}

/// What JSON Web Algorithms calls HMAC with a hash function.
fn short_name(hash: Hash) -> &'static str {
    match hash {
        Hash::Sha1 => "HS1",
        Hash::Sha256 => "HS256",
        Hash::Sha384 => "HS384",
        Hash::Sha512 => "HS512",
    }
}

fn from_url(text: &str) -> Option<Vec<u8>> {
    if text.contains(['+', '/', '=']) {
        return None;
    }
    super::window::decode64(&text.replace('-', "+").replace('_', "/"))
}

fn to_url(bytes: &[u8]) -> String {
    let text = super::window::encode64(bytes);
    let text = text.trim_end_matches('=');
    text.replace('+', "-").replace('/', "_")
}

pub(super) fn export(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    at: H<CryptoKey>,
) -> JsResult<JsValue> {
    let known = page.borrow().secret(at).map(|s| {
        let hash = match s.of {
            For::Signing(hash) => Some(hash),
            _ => None,
        };
        (hash, s.extractable, s.bytes.clone(), s.uses.clone())
    });
    let (hash, extractable, bytes, uses) = known.map_err(|e| boa::host_error(ctx, e))?;
    let Some(hash) = hash else {
        return fail(ctx, "NotSupportedError", "such a key cannot be given back");
    };
    if !extractable {
        return fail(
            ctx,
            "InvalidAccessError",
            "that key is not to be given back",
        );
    }
    match format {
        "raw" => given(ctx, bytes.to_vec()),
        "jwk" => {
            let uses = uses.into_iter().map(|u| js_string!(u).into());
            let uses = JsArray::from_iter(uses, ctx);
            let all = Attribute::all();
            let made = ObjectInitializer::new(ctx)
                .property(js_string!("alg"), js_string!(short_name(hash)), all)
                .property(js_string!("ext"), true, all)
                .property(js_string!("k"), js_string!(to_url(&bytes)), all)
                .property(js_string!("key_ops"), uses, all)
                .property(js_string!("kty"), js_string!("oct"), all)
                .build();
            Ok(JsPromise::resolve(made, ctx)?.into())
        }
        _ => fail(ctx, "NotSupportedError", "a key cannot be written as that"),
    }
}

pub(super) fn generate(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    extractable: bool,
    asked: &[String],
) -> JsResult<JsValue> {
    let of = for_of(ctx, algorithm)?;
    let For::Signing(hash) = of else {
        return unknown(ctx);
    };
    let uses = uses_of(ctx, of, asked)?;
    let length = member(ctx, algorithm, "length")?;
    let bits = if length.is_undefined() {
        hash.block() * 8
    } else {
        usize::try_from(length.to_u32(ctx)?).unwrap_or(usize::MAX)
    };
    if bits == 0 || bits > MOST_BYTES * 8 {
        return fail(ctx, "OperationError", "a key cannot be as long as that");
    }
    let mut bytes = vec![0; bits.div_ceil(8)];
    if !page.borrow_mut().outside.random(&mut bytes) {
        return fail(ctx, "OperationError", "there is nothing random to be had");
    }
    let secret = Secret {
        of,
        bytes: bytes.into(),
        bits,
        extractable,
        uses,
    };
    keep(ctx, page, secret)
}

/// The key at `at`, if `algorithm` is what it is for and `usage` is one of its uses.
fn usable(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    usage: &str,
) -> JsResult<(For, Arc<[u8]>)> {
    let name = name_of(ctx, algorithm)?;
    let known = page.borrow().secret(at).map(|s| {
        let fits = s.of.name().eq_ignore_ascii_case(&name) && s.uses.contains(&usage);
        fits.then(|| (s.of, s.bytes.clone()))
    });
    match known.map_err(|e| boa::host_error(ctx, e))? {
        Some(known) => Ok(known),
        None => fail(ctx, "InvalidAccessError", "that key is not for this"),
    }
}

pub(super) fn sign(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    data: &[u8],
) -> JsResult<JsValue> {
    match usable(ctx, page, algorithm, at, "sign")? {
        (For::Signing(hash), bytes) => given(ctx, Hmac::new(hash, &bytes).of(&[data])),
        _ => unknown(ctx),
    }
}

pub(super) fn verify(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    signature: &[u8],
    data: &[u8],
) -> JsResult<JsValue> {
    match usable(ctx, page, algorithm, at, "verify")? {
        (For::Signing(hash), bytes) => {
            let right = same(&Hmac::new(hash, &bytes).of(&[data]), signature);
            Ok(JsPromise::resolve(right, ctx)?.into())
        }
        _ => unknown(ctx),
    }
}

pub(super) fn derive_bits(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    bits: Option<u32>,
) -> JsResult<JsValue> {
    let (of, secret) = usable(ctx, page, algorithm, at, "deriveBits")?;
    let hash = inner_hash(ctx, algorithm)?;
    let salt = bytes_in(ctx, algorithm, "salt")?;
    let len = bits.filter(|b| b % 8 == 0).map(|b| b as usize / 8);
    let Some(len) = len.filter(|n| *n <= MOST_BYTES) else {
        return fail(ctx, "OperationError", "that is no length to ask for");
    };
    let made = match of {
        For::Pbkdf2 => {
            let rounds = member(ctx, algorithm, "iterations")?.to_u32(ctx)?;
            let blocks = len.div_ceil(hash.of(&[]).len()).max(1) as u32;
            if rounds == 0 || rounds.saturating_mul(blocks) > MOST_ROUNDS {
                return fail(ctx, "OperationError", "that is no number of rounds");
            }
            Some(pbkdf2(hash, &secret, &salt, rounds, len))
        }
        _ => {
            let info = bytes_in(ctx, algorithm, "info")?;
            hkdf(hash, &secret, &salt, &info, len)
        }
    };
    match made {
        Some(made) => given(ctx, made),
        None => fail(ctx, "OperationError", "that is more than there is"),
    }
}

/// `key.algorithm`.
pub(super) fn algorithm(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: H<CryptoKey>,
) -> JsResult<JsValue> {
    let known = page.borrow().secret(at).map(|s| (s.of, s.bits));
    let (of, bits) = known.map_err(|e| boa::host_error(ctx, e))?;
    let all = Attribute::all();
    let mut hash = None;
    if let For::Signing(h) = of {
        let made = ObjectInitializer::new(ctx)
            .property(js_string!("name"), js_string!(h.name()), all)
            .build();
        hash = Some(made);
    }
    let mut made = ObjectInitializer::new(ctx);
    made.property(js_string!("name"), js_string!(of.name()), all);
    if let Some(hash) = hash {
        made.property(js_string!("hash"), hash, all);
        made.property(js_string!("length"), bits as f64, all);
    }
    Ok(made.build().into())
}

/// `key.usages`.
pub(super) fn usages(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: H<CryptoKey>,
) -> JsResult<JsValue> {
    let known = page.borrow().secret(at).map(|s| s.uses.clone());
    let uses = known.map_err(|e| boa::host_error(ctx, e))?;
    let uses = uses.into_iter().map(|u| js_string!(u).into());
    Ok(JsArray::from_iter(uses, ctx).into())
}

impl host::CryptoKeyHost for Page {
    fn r#type(&mut self, this: H<CryptoKey>) -> R<String> {
        self.secret(this).map(|_| "secret".to_owned())
    }

    fn extractable(&mut self, this: H<CryptoKey>) -> R<bool> {
        self.secret(this).map(|s| s.extractable)
    }
}
