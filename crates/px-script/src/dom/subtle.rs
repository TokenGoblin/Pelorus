//! `crypto.subtle` (Web Cryptography): digests, signatures, hiding, and keys made out of
//! others or of a password. What it lacks is refused with a `NotSupportedError`, as the
//! standard has it for an algorithm that a browser does not know (ADR 068, ADR 132).

mod keys;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};

use super::host::{self, CryptoKey, rt};
use super::things::Thing;
use super::{H, Kind, Page, R, boa, from_key, key};
use crate::hash::{Hash, Hmac, hkdf, pbkdf2, same};
use crate::secret::aes::Aes;
use crate::secret::curve::{Curve, Pair};
use crate::secret::rsa::Rsa;
pub(super) use keys::{export, generate, import};
use px_websec::parcel::Key as Kept;

/// Most rounds of PBKDF2 asked for at once: a page waits for them.
const MOST_ROUNDS: u32 = 10_000_000;
/// Most bytes of a key that is made here or derived.
const MOST_BYTES: usize = 1 << 16;

/// A way to use AES.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Cbc,
    Ctr,
    Gcm,
    Wrap,
}

/// A way to use RSA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scheme {
    Hiding,
    Signing,
    Salted,
}

/// What a key is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum For {
    /// HMAC.
    Signing(Hash),
    Pbkdf2,
    Hkdf,
    Aes(Mode),
    Rsa(Scheme, Hash),
    Ecdsa(Curve),
    Ecdh(Curve),
}

impl For {
    /// One of each. What stands here for a hash function or a curve is not looked at.
    const ALL: [Self; 12] = [
        For::Signing(Hash::Sha1),
        For::Pbkdf2,
        For::Hkdf,
        For::Aes(Mode::Cbc),
        For::Aes(Mode::Ctr),
        For::Aes(Mode::Gcm),
        For::Aes(Mode::Wrap),
        For::Rsa(Scheme::Hiding, Hash::Sha1),
        For::Rsa(Scheme::Signing, Hash::Sha1),
        For::Rsa(Scheme::Salted, Hash::Sha1),
        For::Ecdsa(Curve::P256),
        For::Ecdh(Curve::P256),
    ];

    /// The name of its hash function or curve.
    fn with(self) -> &'static str {
        match self {
            For::Signing(hash) | For::Rsa(_, hash) => hash.name(),
            For::Ecdsa(curve) | For::Ecdh(curve) => curve.name(),
            For::Pbkdf2 | For::Hkdf | For::Aes(_) => "",
        }
    }

    fn name(self) -> &'static str {
        match self {
            For::Signing(_) => "HMAC",
            For::Pbkdf2 => "PBKDF2",
            For::Hkdf => "HKDF",
            For::Aes(Mode::Cbc) => "AES-CBC",
            For::Aes(Mode::Ctr) => "AES-CTR",
            For::Aes(Mode::Gcm) => "AES-GCM",
            For::Aes(Mode::Wrap) => "AES-KW",
            For::Rsa(Scheme::Hiding, _) => "RSA-OAEP",
            For::Rsa(Scheme::Signing, _) => "RSASSA-PKCS1-v1_5",
            For::Rsa(Scheme::Salted, _) => "RSA-PSS",
            For::Ecdsa(_) => "ECDSA",
            For::Ecdh(_) => "ECDH",
        }
    }

    /// What such a key may be used for: a secret one or the public one of two, and the
    /// private one.
    fn uses(self, is_private: bool) -> &'static [&'static str] {
        match self {
            For::Signing(_) => &["sign", "verify"],
            For::Aes(Mode::Wrap) => &["wrapKey", "unwrapKey"],
            For::Aes(_) => &["encrypt", "decrypt", "wrapKey", "unwrapKey"],
            For::Pbkdf2 | For::Hkdf => &["deriveKey", "deriveBits"],
            For::Ecdh(_) if is_private => &["deriveKey", "deriveBits"],
            For::Ecdh(_) => &[],
            For::Rsa(Scheme::Hiding, _) if is_private => &["decrypt", "unwrapKey"],
            For::Rsa(Scheme::Hiding, _) => &["encrypt", "wrapKey"],
            For::Rsa(..) | For::Ecdsa(_) if is_private => &["sign"],
            For::Rsa(..) | For::Ecdsa(_) => &["verify"],
        }
    }
}

/// A key itself.
#[derive(Clone)]
pub(crate) enum What {
    /// So many bits.
    Bytes(Arc<[u8]>, usize),
    Rsa(Arc<Rsa>),
    Curve(Arc<Pair>),
}

impl What {
    fn is_private(&self) -> bool {
        match self {
            What::Bytes(..) => false,
            What::Rsa(key) => key.own.is_some(),
            What::Curve(key) => key.d.is_some(),
        }
    }
}

/// A `CryptoKey`.
#[derive(Clone)]
pub(crate) struct Secret {
    of: For,
    what: What,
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

fn curve_of(ctx: &mut Context, algorithm: &JsValue) -> JsResult<Curve> {
    let name = member(ctx, algorithm, "namedCurve")?;
    let name = name.to_string(ctx)?.to_std_string_lossy();
    match Curve::ALL.into_iter().find(|c| c.name() == name) {
        Some(curve) => Ok(curve),
        None => unknown(ctx),
    }
}

/// What an algorithm that keys are for is, with its hash function or curve if it has one.
fn for_of(ctx: &mut Context, algorithm: &JsValue) -> JsResult<For> {
    let name = name_of(ctx, algorithm)?;
    let all = For::ALL;
    let found = all
        .into_iter()
        .find(|f| f.name().eq_ignore_ascii_case(&name));
    match found {
        Some(For::Signing(_)) => Ok(For::Signing(inner_hash(ctx, algorithm)?)),
        Some(For::Rsa(scheme, _)) => Ok(For::Rsa(scheme, inner_hash(ctx, algorithm)?)),
        Some(For::Ecdsa(_)) => Ok(For::Ecdsa(curve_of(ctx, algorithm)?)),
        Some(For::Ecdh(_)) => Ok(For::Ecdh(curve_of(ctx, algorithm)?)),
        Some(f) => Ok(f),
        None => unknown(ctx),
    }
}

/// The bytes of a member that has to be some.
fn bytes_in(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<Vec<u8>> {
    let v = member(ctx, of, name)?;
    Ok(boa::conv_bytes(ctx, &v, "BufferSource")?.0)
}

/// Those of a member that need not be there.
fn some_bytes(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<Vec<u8>> {
    if member(ctx, of, name)?.is_undefined() {
        return Ok(Vec::new());
    }
    bytes_in(ctx, of, name)
}

/// A number that need not be there.
fn number_in(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<Option<usize>> {
    let v = member(ctx, of, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let n = v.to_number(ctx)?;
    if !(0.0..4_294_967_296.0).contains(&n) {
        let why = format!("{name} is no such number");
        return Err(JsNativeError::typ().with_message(why).into());
    }
    Ok(Some(n as usize))
}

fn resolved(ctx: &mut Context, v: impl Into<JsValue>) -> JsResult<JsValue> {
    Ok(JsPromise::resolve(v.into(), ctx)?.into())
}

fn buffer(ctx: &mut Context, bytes: Vec<u8>) -> JsResult<JsValue> {
    boa::bytes_out(ctx, rt::Bytes(bytes), "ArrayBuffer")
}

fn given(ctx: &mut Context, bytes: Vec<u8>) -> JsResult<JsValue> {
    let buffer = buffer(ctx, bytes)?;
    resolved(ctx, buffer)
}

/// What was made, or that it could not be.
fn made(ctx: &mut Context, bytes: Option<Vec<u8>>) -> JsResult<Vec<u8>> {
    match bytes {
        Some(bytes) => Ok(bytes),
        None => fail(ctx, "OperationError", "that cannot be done with this key"),
    }
}

/// Bytes nobody can foretell.
fn by_chance(page: &Rc<RefCell<Page>>) -> impl FnMut(&mut [u8]) -> bool {
    let page = page.clone();
    move |bytes| page.borrow_mut().outside.random(bytes)
}

fn some_by_chance(ctx: &mut Context, page: &Rc<RefCell<Page>>, len: usize) -> JsResult<Vec<u8>> {
    let mut bytes = vec![0; len];
    if !by_chance(page)(&mut bytes) {
        return fail(ctx, "OperationError", "there is nothing random to be had");
    }
    Ok(bytes)
}

/// The script's object for a key.
fn keep(ctx: &mut Context, page: &Rc<RefCell<Page>>, secret: Secret) -> JsResult<JsValue> {
    let at = page
        .borrow_mut()
        .things
        .add(Thing::Secret(Box::new(secret)));
    boa::wrap::<Page, CryptoKey>(ctx, "CryptoKey", from_key(at))
}

/// Another object for the same key, if that is what `v` is.
pub(super) fn copied(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    v: &JsValue,
) -> JsResult<Option<JsValue>> {
    if boa::handle_of::<Page>(ctx, v, "CryptoKey")?.is_none() {
        return Ok(None);
    }
    let at = boa::arg_handle::<Page, CryptoKey>(ctx, v, "CryptoKey")?;
    let secret = secret_at(ctx, page, at)?;
    keep(ctx, page, secret).map(Some)
}

/// A key on its way to another process, if that is what `v` is. Whether a page may have it as it
/// is goes with it.
pub(super) fn packed(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    v: &JsValue,
) -> JsResult<Option<Kept>> {
    if boa::handle_of::<Page>(ctx, v, "CryptoKey")?.is_none() {
        return Ok(None);
    }
    let at = boa::arg_handle::<Page, CryptoKey>(ctx, v, "CryptoKey")?;
    let known = secret_at(ctx, page, at)?;
    let units = |s: &str| s.encode_utf16().collect();
    let is_private = known.what.is_private();
    let (bytes, bits) = match &known.what {
        What::Bytes(bytes, bits) => (Some(bytes.to_vec()), *bits),
        What::Rsa(key) if is_private => (key.to_private(), 0),
        What::Rsa(key) => (Some(key.to_public()), 0),
        What::Curve(key) if is_private => (key.to_private(), 0),
        What::Curve(key) => (Some(key.to_public()), 0),
    };
    Ok(bytes.map(|bytes| Kept {
        name: units(known.of.name()),
        with: units(known.of.with()),
        kind: match &known.what {
            What::Bytes(..) => Kept::SECRET,
            _ if is_private => Kept::PRIVATE,
            _ => Kept::PUBLIC,
        },
        extractable: known.extractable,
        uses: (0..).zip(USES).fold(0, |all, (n, u)| {
            all | u8::from(known.uses.contains(&u)) << n
        }),
        bits: u32::try_from(bits).unwrap_or(0),
        bytes,
    }))
}

/// And out of it. `None` for what no page could have sent.
pub(super) fn unpacked(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    kept: &Kept,
) -> JsResult<Option<JsValue>> {
    match read(kept) {
        Some(secret) => keep(ctx, page, secret).map(Some),
        None => Ok(None),
    }
}

fn read(kept: &Kept) -> Option<Secret> {
    let name = String::from_utf16(&kept.name).ok()?;
    let with = String::from_utf16(&kept.with).ok()?;
    let of = For::ALL.into_iter().find(|f| f.name() == name)?;
    let curve = || Curve::ALL.into_iter().find(|c| c.name() == with);
    let of = match of {
        For::Signing(_) => For::Signing(Hash::named(&with)?),
        For::Rsa(scheme, _) => For::Rsa(scheme, Hash::named(&with)?),
        For::Ecdsa(_) => For::Ecdsa(curve()?),
        For::Ecdh(_) => For::Ecdh(curve()?),
        _ => of,
    };
    let (bytes, bits) = (kept.bytes.as_slice(), kept.bits as usize);
    let is_private = kept.kind == Kept::PRIVATE;
    let what = match (of, kept.kind) {
        (For::Rsa(..), Kept::PUBLIC) => What::Rsa(Rsa::from_public(bytes)?.into()),
        (For::Rsa(..), Kept::PRIVATE) => What::Rsa(Rsa::from_private(bytes)?.into()),
        (For::Ecdsa(c) | For::Ecdh(c), Kept::PUBLIC) => {
            What::Curve(Pair::from_public(c, bytes)?.into())
        }
        (For::Ecdsa(c) | For::Ecdh(c), Kept::PRIVATE) => {
            What::Curve(Pair::from_private(c, bytes)?.into())
        }
        (For::Rsa(..) | For::Ecdsa(_) | For::Ecdh(_), _) | (_, Kept::PUBLIC | Kept::PRIVATE) => {
            return None;
        }
        (For::Aes(_), _) if !matches!(bits, 128 | 192 | 256) => return None,
        _ if bits.div_ceil(8) != bytes.len() => return None,
        _ => What::Bytes(bytes.into(), bits),
    };
    let named = USES.into_iter().zip(0..);
    let uses: Vec<_> = named
        .filter(|(_, n)| kept.uses >> n & 1 == 1)
        .map(|(u, _)| u)
        .collect();
    let fits = uses.iter().all(|u| of.uses(is_private).contains(u));
    fits.then_some(Secret {
        of,
        what,
        extractable: kept.extractable,
        uses,
    })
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

fn secret_at(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: H<CryptoKey>) -> JsResult<Secret> {
    let known = page.borrow().secret(at).cloned();
    known.map_err(|e| boa::host_error(ctx, e))
}

pub(super) fn digest(ctx: &mut Context, algorithm: &JsValue, data: &[u8]) -> JsResult<JsValue> {
    let hash = hash_of(ctx, algorithm)?;
    given(ctx, hash.of(&[data]))
}

/// The key at `at`, if `algorithm` is what it is for and `usage` is one of its uses.
fn usable(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    usage: &str,
) -> JsResult<(For, What)> {
    let name = name_of(ctx, algorithm)?;
    let known = secret_at(ctx, page, at)?;
    if !known.of.name().eq_ignore_ascii_case(&name) || !known.uses.contains(&usage) {
        return fail(ctx, "InvalidAccessError", "that key is not for this");
    }
    Ok((known.of, known.what))
}

pub(super) fn sign(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    data: &[u8],
) -> JsResult<JsValue> {
    let done = match usable(ctx, page, algorithm, at, "sign")? {
        (For::Signing(hash), What::Bytes(bytes, _)) => Some(Hmac::new(hash, &bytes).of(&[data])),
        (For::Rsa(Scheme::Signing, hash), What::Rsa(key)) => key.sign(hash, data),
        (For::Rsa(Scheme::Salted, hash), What::Rsa(key)) => {
            let len = number_in(ctx, algorithm, "saltLength")?.unwrap_or(0);
            if len > key.n.len() {
                return fail(ctx, "OperationError", "there is no room for that much salt");
            }
            let salt = some_by_chance(ctx, page, len)?;
            key.sign_salted(hash, data, &salt)
        }
        (For::Ecdsa(_), What::Curve(key)) => {
            let hash = inner_hash(ctx, algorithm)?;
            key.sign(hash, data, &mut by_chance(page))
        }
        _ => return unknown(ctx),
    };
    let done = made(ctx, done)?;
    given(ctx, done)
}

pub(super) fn verify(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    signature: &[u8],
    data: &[u8],
) -> JsResult<JsValue> {
    let right = match usable(ctx, page, algorithm, at, "verify")? {
        (For::Signing(hash), What::Bytes(bytes, _)) => {
            same(&Hmac::new(hash, &bytes).of(&[data]), signature)
        }
        (For::Rsa(Scheme::Signing, hash), What::Rsa(key)) => key.is_signed(hash, data, signature),
        (For::Rsa(Scheme::Salted, hash), What::Rsa(key)) => {
            let len = number_in(ctx, algorithm, "saltLength")?.unwrap_or(0);
            key.is_signed_salted(hash, data, len, signature)
        }
        (For::Ecdsa(_), What::Curve(key)) => {
            let hash = inner_hash(ctx, algorithm)?;
            key.is_signed(hash, data, signature)
        }
        _ => return unknown(ctx),
    };
    resolved(ctx, right)
}

/// 16 bytes that an algorithm needs.
fn block_in(ctx: &mut Context, algorithm: &JsValue, name: &str) -> JsResult<[u8; 16]> {
    match <[u8; 16]>::try_from(bytes_in(ctx, algorithm, name)?) {
        Ok(block) => Ok(block),
        Err(_) => fail(ctx, "OperationError", "that has to be 16 bytes long"),
    }
}

/// Hide `data` with a key, or show it again.
fn changed(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    key: &(For, What),
    data: &[u8],
    hides: bool,
) -> JsResult<Vec<u8>> {
    let done = match key {
        (For::Rsa(Scheme::Hiding, hash), What::Rsa(key)) => {
            let label = some_bytes(ctx, algorithm, "label")?;
            if hides {
                let seed = some_by_chance(ctx, page, hash.of(&[]).len())?;
                key.hide(*hash, &label, data, &seed)
            } else {
                key.show(*hash, &label, data)
            }
        }
        (For::Aes(mode), What::Bytes(key, _)) => {
            let aes = Aes::new(key);
            let aes = aes.as_ref();
            match mode {
                Mode::Cbc => {
                    let iv = block_in(ctx, algorithm, "iv")?;
                    if hides {
                        aes.map(|a| a.cbc(data, iv))
                    } else {
                        aes.and_then(|a| a.uncbc(data, iv))
                    }
                }
                Mode::Ctr => {
                    let count = block_in(ctx, algorithm, "counter")?;
                    let bits = number_in(ctx, algorithm, "length")?.unwrap_or(0);
                    aes.and_then(|a| a.ctr(data, count, u32::try_from(bits).ok()?))
                }
                Mode::Gcm => {
                    let iv = bytes_in(ctx, algorithm, "iv")?;
                    let also = some_bytes(ctx, algorithm, "additionalData")?;
                    let tag = number_in(ctx, algorithm, "tagLength")?.unwrap_or(128);
                    if iv.is_empty() || !matches!(tag, 32 | 64 | 96 | 104 | 112 | 120 | 128) {
                        return fail(ctx, "OperationError", "that cannot be begun with");
                    }
                    if hides {
                        aes.map(|a| a.gcm(data, &iv, &also, tag / 8))
                    } else {
                        aes.and_then(|a| a.ungcm(data, &iv, &also, tag / 8))
                    }
                }
                Mode::Wrap if hides => aes.and_then(|a| a.wrap(data)),
                Mode::Wrap => aes.and_then(|a| a.unwrap(data)),
            }
        }
        _ => return unknown(ctx),
    };
    made(ctx, done)
}

pub(super) fn encrypt(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    data: &[u8],
) -> JsResult<JsValue> {
    let key = usable(ctx, page, algorithm, at, "encrypt")?;
    let done = changed(ctx, page, algorithm, &key, data, true)?;
    given(ctx, done)
}

pub(super) fn decrypt(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    data: &[u8],
) -> JsResult<JsValue> {
    let key = usable(ctx, page, algorithm, at, "decrypt")?;
    let done = changed(ctx, page, algorithm, &key, data, false)?;
    given(ctx, done)
}

pub(super) fn wrap(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    at: H<CryptoKey>,
    with: H<CryptoKey>,
    algorithm: &JsValue,
) -> JsResult<JsValue> {
    let key = usable(ctx, page, algorithm, with, "wrapKey")?;
    let mut data = keys::written(ctx, page, format, at)?;
    // Only eights of bytes can be hidden so, and room in JSON means nothing.
    if key.0 == For::Aes(Mode::Wrap) && format == "jwk" {
        data.resize(data.len().next_multiple_of(8), b' ');
    }
    let done = changed(ctx, page, algorithm, &key, &data, true)?;
    given(ctx, done)
}

pub(super) fn unwrap(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    hidden: &[u8],
    (with, algorithm): (H<CryptoKey>, &JsValue),
    (of, extractable, asked): (&JsValue, bool, &[String]),
) -> JsResult<JsValue> {
    let key = usable(ctx, page, algorithm, with, "unwrapKey")?;
    let data = changed(ctx, page, algorithm, &key, hidden, false)?;
    let data = if format == "jwk" {
        let text = String::from_utf8_lossy(&data);
        match super::fetch::json(ctx, page, &text) {
            Ok(v) if v.is_object() => v,
            _ => return fail(ctx, "DataError", "there is no key in it"),
        }
    } else {
        buffer(ctx, data)?
    };
    import(ctx, page, format, &data, of, extractable, asked)
}

/// So many bits out of a key, or as many as there are.
fn derived(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    key: (For, What),
    bits: Option<usize>,
) -> JsResult<Vec<u8>> {
    if let (For::Ecdh(curve), What::Curve(own)) = &key {
        let with = member(ctx, algorithm, "public")?;
        let with = boa::arg_handle::<Page, CryptoKey>(ctx, &with, "CryptoKey")?;
        let with = secret_at(ctx, page, with)?;
        let other = match &with.what {
            What::Curve(k) if k.d.is_none() && with.of == For::Ecdh(*curve) => k,
            _ => return fail(ctx, "InvalidAccessError", "that key does not fit this one"),
        };
        let mut all = made(ctx, own.shared(other))?;
        let bits = bits.unwrap_or(all.len() * 8);
        if bits > all.len() * 8 {
            return fail(ctx, "OperationError", "that is more than there is");
        }
        all.truncate(bits.div_ceil(8));
        if let Some(last) = all.last_mut().filter(|_| !bits.is_multiple_of(8)) {
            *last &= 0xff << (8 - bits % 8);
        }
        return Ok(all);
    }
    let (of, What::Bytes(secret, _)) = key else {
        return unknown(ctx);
    };
    let hash = inner_hash(ctx, algorithm)?;
    let salt = bytes_in(ctx, algorithm, "salt")?;
    let len = bits.filter(|b| b % 8 == 0).map(|b| b / 8);
    let Some(len) = len.filter(|n| *n <= MOST_BYTES) else {
        return fail(ctx, "OperationError", "that is no length to ask for");
    };
    let out = match of {
        For::Pbkdf2 => {
            let rounds = member(ctx, algorithm, "iterations")?.to_u32(ctx)?;
            let blocks = len.div_ceil(hash.of(&[]).len()).max(1) as u32;
            if rounds == 0 || rounds.saturating_mul(blocks) > MOST_ROUNDS {
                return fail(ctx, "OperationError", "that is no number of rounds");
            }
            Some(pbkdf2(hash, &secret, &salt, rounds, len))
        }
        For::Hkdf => {
            let info = bytes_in(ctx, algorithm, "info")?;
            hkdf(hash, &secret, &salt, &info, len)
        }
        _ => return unknown(ctx),
    };
    made(ctx, out)
}

pub(super) fn derive_bits(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    bits: Option<u32>,
) -> JsResult<JsValue> {
    let key = usable(ctx, page, algorithm, at, "deriveBits")?;
    let done = derived(ctx, page, algorithm, key, bits.map(|b| b as usize))?;
    given(ctx, done)
}

pub(super) fn derive_key(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    at: H<CryptoKey>,
    of: &JsValue,
    extractable: bool,
    asked: &[String],
) -> JsResult<JsValue> {
    let bits = match for_of(ctx, of)? {
        For::Signing(hash) => Some(keys::bits_of(ctx, of, hash)?),
        For::Aes(_) => Some(keys::aes_bits(ctx, of)?),
        For::Pbkdf2 | For::Hkdf => None,
        _ => return unknown(ctx),
    };
    let key = usable(ctx, page, algorithm, at, "deriveKey")?;
    let done = derived(ctx, page, algorithm, key, bits)?;
    let done = buffer(ctx, done)?;
    import(ctx, page, "raw", &done, of, extractable, asked)
}

/// `key.algorithm`.
pub(super) fn algorithm(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: H<CryptoKey>,
) -> JsResult<JsValue> {
    let known = secret_at(ctx, page, at)?;
    let all = Attribute::all();
    let hash = match known.of {
        For::Signing(hash) | For::Rsa(_, hash) => {
            let mut made = ObjectInitializer::new(ctx);
            made.property(js_string!("name"), js_string!(hash.name()), all);
            Some(made.build())
        }
        _ => None,
    };
    let exponent = match &known.what {
        What::Rsa(key) => {
            let bytes = rt::Bytes(key.e.clone());
            Some(boa::bytes_out(ctx, bytes, "Uint8Array")?)
        }
        _ => None,
    };
    let mut made = ObjectInitializer::new(ctx);
    made.property(js_string!("name"), js_string!(known.of.name()), all);
    match (known.of, &known.what) {
        (For::Aes(_), What::Bytes(_, bits)) => {
            made.property(js_string!("length"), *bits as f64, all);
        }
        (_, What::Rsa(key)) => {
            made.property(js_string!("modulusLength"), key.bits() as f64, all);
        }
        (_, What::Curve(key)) => {
            made.property(js_string!("namedCurve"), js_string!(key.of.name()), all);
        }
        _ => {}
    }
    if let Some(e) = exponent {
        made.property(js_string!("publicExponent"), e, all);
    }
    if let Some(hash) = hash {
        made.property(js_string!("hash"), hash, all);
    }
    if let (For::Signing(_), What::Bytes(_, bits)) = (known.of, &known.what) {
        made.property(js_string!("length"), *bits as f64, all);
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
        let kind = match &self.secret(this)?.what {
            What::Bytes(..) => "secret",
            of if of.is_private() => "private",
            _ => "public",
        };
        Ok(kind.to_owned())
    }

    fn extractable(&mut self, this: H<CryptoKey>) -> R<bool> {
        self.secret(this).map(|s| s.extractable)
    }
}
