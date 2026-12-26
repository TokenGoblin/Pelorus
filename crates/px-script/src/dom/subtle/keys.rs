//! Keys read, written and made.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};

use super::super::host::CryptoKey;
use super::super::{H, Page, boa};
use super::{For, MOST_BYTES, Mode, Scheme, Secret, USES, What};
use super::{buffer, by_chance, fail, for_of, keep, member, number_in, resolved, secret_at};
use super::{some_by_chance, unknown};
use crate::hash::Hash;
use crate::secret::curve::{Curve, Pair};
use crate::secret::rsa::{Own, Rsa};

/// Longest RSA key that is made here, in bits: a page waits for it.
const MOST_MADE: usize = 4096;

fn no_key<T>(ctx: &mut Context) -> JsResult<T> {
    fail(ctx, "DataError", "that is no such key")
}

fn wrong<T>(why: String) -> JsResult<T> {
    Err(JsNativeError::typ().with_message(why).into())
}

/// Those of `asked` that are uses, once each; none may be one that such a key does not have.
fn uses_of(ctx: &mut Context, all: &[&str], asked: &[String]) -> JsResult<Vec<&'static str>> {
    if let Some(odd) = asked.iter().find(|a| !USES.contains(&a.as_str())) {
        return wrong(format!("{odd:?} is no use of a key"));
    }
    if asked.iter().any(|a| !all.contains(&a.as_str())) {
        return fail(ctx, "SyntaxError", "such a key cannot be used for that");
    }
    let is_asked = |u: &&str| asked.iter().any(|a| a == u);
    Ok(USES.into_iter().filter(is_asked).collect())
}

/// How long a key for HMAC is to be, in bits.
pub fn bits_of(ctx: &mut Context, algorithm: &JsValue, hash: Hash) -> JsResult<usize> {
    let bits = number_in(ctx, algorithm, "length")?;
    let bits = bits.unwrap_or(hash.block() * 8);
    if bits == 0 || bits > MOST_BYTES * 8 {
        return fail(ctx, "OperationError", "a key cannot be as long as that");
    }
    Ok(bits)
}

/// And one for AES.
pub fn aes_bits(ctx: &mut Context, algorithm: &JsValue) -> JsResult<usize> {
    match number_in(ctx, algorithm, "length")? {
        Some(bits @ (128 | 192 | 256)) => Ok(bits),
        Some(_) => fail(ctx, "OperationError", "a key cannot be as long as that"),
        None => wrong("a key needs a length".to_owned()),
    }
}

/// A key written as JSON has it (RFC 7517).
struct Jwk<'a>(&'a JsValue);

impl Jwk<'_> {
    fn text(&self, ctx: &mut Context, name: &str) -> JsResult<Option<String>> {
        let v = member(ctx, self.0, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        Ok(Some(v.to_string(ctx)?.to_std_string_lossy()))
    }

    fn bytes(&self, ctx: &mut Context, name: &str) -> JsResult<Vec<u8>> {
        match self.text(ctx, name)?.and_then(|t| from_url(&t)) {
            Some(bytes) => Ok(bytes),
            None => no_key(ctx),
        }
    }

    /// Whether what it says of itself fits what is asked of it.
    fn check(
        &self,
        ctx: &mut Context,
        of: For,
        len: usize,
        extractable: bool,
        uses: &[&str],
    ) -> JsResult<()> {
        let (kind, alg) = (self.text(ctx, "kty")?, self.text(ctx, "alg")?);
        let (what, own) = match of {
            For::Rsa(..) => ("RSA", short_name(of, len)),
            For::Ecdsa(_) | For::Ecdh(_) => ("EC", short_name(of, len)),
            _ => ("oct", short_name(of, len)),
        };
        let mut fits = kind.as_deref() == Some(what);
        // What agrees on a secret has many names.
        fits &= alg.is_none() || own.is_none() || alg == own;
        let job = match of {
            For::Signing(_) | For::Ecdsa(_) | For::Rsa(Scheme::Signing | Scheme::Salted, _) => {
                "sig"
            }
            _ => "enc",
        };
        let asked = self.text(ctx, "use")?;
        fits &= uses.is_empty() || asked.is_none_or(|u| u == job);
        let ext = member(ctx, self.0, "ext")?;
        fits &= !extractable || ext.is_undefined() || ext.to_boolean();
        let ops = member(ctx, self.0, "key_ops")?;
        if !ops.is_undefined() {
            let mut known = Vec::new();
            for op in boa::iterate(ctx, &ops)? {
                let op = op.to_string(ctx)?.to_std_string_lossy();
                fits &= !known.contains(&op);
                known.push(op);
            }
            fits &= uses.iter().all(|u| known.iter().any(|k| k == u));
        }
        if fits { Ok(()) } else { no_key(ctx) }
    }
}

/// What JSON Web Algorithms calls it, with a key of so many bytes.
fn short_name(of: For, len: usize) -> Option<String> {
    let digits = |hash: Hash| hash.name().trim_start_matches("SHA-").to_owned();
    Some(match of {
        For::Signing(hash) => format!("HS{}", digits(hash)),
        For::Aes(mode) => {
            let mode = match mode {
                Mode::Cbc => "CBC",
                Mode::Ctr => "CTR",
                Mode::Gcm => "GCM",
                Mode::Wrap => "KW",
            };
            format!("A{}{mode}", len * 8)
        }
        For::Rsa(Scheme::Hiding, Hash::Sha1) => "RSA-OAEP".to_owned(),
        For::Rsa(Scheme::Hiding, hash) => format!("RSA-OAEP-{}", digits(hash)),
        For::Rsa(Scheme::Signing, hash) => format!("RS{}", digits(hash)),
        For::Rsa(Scheme::Salted, hash) => format!("PS{}", digits(hash)),
        For::Ecdsa(Curve::P256) => "ES256".to_owned(),
        For::Ecdsa(Curve::P384) => "ES384".to_owned(),
        For::Ecdsa(Curve::P521) => "ES512".to_owned(),
        For::Ecdh(_) | For::Pbkdf2 | For::Hkdf => return None,
    })
}

fn from_url(text: &str) -> Option<Vec<u8>> {
    if text.contains(['+', '/', '=']) {
        return None;
    }
    super::super::window::decode64(&text.replace('-', "+").replace('_', "/"))
}

fn to_url(bytes: &[u8]) -> String {
    let text = super::super::window::encode64(bytes);
    let text = text.trim_end_matches('=');
    text.replace('+', "-").replace('/', "_")
}

/// How a key is written.
fn is_format(format: &str) -> JsResult<()> {
    if matches!(format, "raw" | "spki" | "pkcs8" | "jwk") {
        return Ok(());
    }
    wrong(format!("{format:?} is no way to write a key"))
}

pub(in super::super) fn import(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    data: &JsValue,
    algorithm: &JsValue,
    extractable: bool,
    asked: &[String],
) -> JsResult<JsValue> {
    is_format(format)?;
    let of = for_of(ctx, algorithm)?;
    let is_jwk = format == "jwk";
    let bytes = match boa::conv_bytes(ctx, data, "BufferSource") {
        Ok(_) if is_jwk => return wrong("those are bytes, not a key in JSON".to_owned()),
        Ok(bytes) => bytes.0,
        Err(e) if !is_jwk || !data.is_object() => return Err(e),
        Err(_) => Vec::new(),
    };
    if format == "raw" && matches!(of, For::Rsa(..)) {
        return fail(ctx, "NotSupportedError", "a key cannot be read from that");
    }
    let jwk = Jwk(data);
    let is_private = format == "pkcs8" || is_jwk && jwk.text(ctx, "d")?.is_some();
    let uses = uses_of(ctx, of.uses(is_private), asked)?;
    let mut extractable = extractable;
    let what = match of {
        For::Signing(_) | For::Aes(_) | For::Pbkdf2 | For::Hkdf => {
            let bytes = match format {
                "raw" => bytes,
                "jwk" if !matches!(of, For::Pbkdf2 | For::Hkdf) => {
                    let bytes = jwk.bytes(ctx, "k")?;
                    jwk.check(ctx, of, bytes.len(), extractable, &uses)?;
                    bytes
                }
                _ => return fail(ctx, "NotSupportedError", "a key cannot be read from that"),
            };
            secret(ctx, of, algorithm, bytes, extractable)?
        }
        For::Rsa(..) => {
            let key = match format {
                "spki" => Rsa::from_public(&bytes),
                "pkcs8" => Rsa::from_private(&bytes),
                "jwk" => {
                    jwk.check(ctx, of, 0, extractable, &uses)?;
                    let own = if is_private {
                        Some(Own {
                            d: jwk.bytes(ctx, "d")?,
                            p: jwk.bytes(ctx, "p")?,
                            q: jwk.bytes(ctx, "q")?,
                            dp: jwk.bytes(ctx, "dp")?,
                            dq: jwk.bytes(ctx, "dq")?,
                            qi: jwk.bytes(ctx, "qi")?,
                        })
                    } else {
                        None
                    };
                    Rsa::new(&jwk.bytes(ctx, "n")?, &jwk.bytes(ctx, "e")?, own)
                }
                _ => return fail(ctx, "NotSupportedError", "a key cannot be read from that"),
            };
            key.map(|k| What::Rsa(k.into()))
        }
        For::Ecdsa(curve) | For::Ecdh(curve) => {
            let key = match format {
                "raw" => Pair::from_raw(curve, &bytes),
                "spki" => Pair::from_public(curve, &bytes),
                "pkcs8" => Pair::from_private(curve, &bytes),
                _ => {
                    jwk.check(ctx, of, 0, extractable, &uses)?;
                    if jwk.text(ctx, "crv")?.as_deref() != Some(curve.name()) {
                        return no_key(ctx);
                    }
                    let (x, y) = (jwk.bytes(ctx, "x")?, jwk.bytes(ctx, "y")?);
                    let d = match is_private {
                        true => Some(jwk.bytes(ctx, "d")?),
                        false => None,
                    };
                    Pair::new(curve, &x, &y, d.as_deref())
                }
            };
            key.map(|k| What::Curve(k.into()))
        }
    };
    let Some(what) = what else {
        return no_key(ctx);
    };
    let is_public = !matches!(what, What::Bytes(..)) && !is_private;
    if uses.is_empty() && !is_public {
        return fail(ctx, "SyntaxError", "a key has to be of some use");
    }
    if matches!(of, For::Pbkdf2 | For::Hkdf) {
        extractable = false;
    }
    let secret = Secret {
        of,
        what,
        extractable,
        uses,
    };
    let key = keep(ctx, page, secret)?;
    resolved(ctx, key)
}

/// A key that is some bytes.
fn secret(
    ctx: &mut Context,
    of: For,
    algorithm: &JsValue,
    bytes: Vec<u8>,
    extractable: bool,
) -> JsResult<Option<What>> {
    let mut bits = bytes.len() * 8;
    match of {
        For::Signing(_) => {
            if let Some(n) = number_in(ctx, algorithm, "length")? {
                if n > bits || n + 8 <= bits {
                    return Ok(None);
                }
                bits = n;
            }
            if bits == 0 {
                return Ok(None);
            }
        }
        For::Aes(_) if !matches!(bits, 128 | 192 | 256) => return Ok(None),
        For::Pbkdf2 | For::Hkdf if extractable => {
            return fail(ctx, "SyntaxError", "such a key cannot be given back");
        }
        _ => {}
    }
    Ok(Some(What::Bytes(bytes.into(), bits)))
}

/// What a key is given back as.
enum Form {
    Bytes(Vec<u8>),
    Json(JsValue),
}

fn form(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    at: H<CryptoKey>,
) -> JsResult<Form> {
    is_format(format)?;
    let known = secret_at(ctx, page, at)?;
    if matches!(known.of, For::Pbkdf2 | For::Hkdf) {
        return fail(ctx, "NotSupportedError", "such a key cannot be given back");
    }
    if !known.extractable {
        let why = "that key is not to be given back";
        return fail(ctx, "InvalidAccessError", why);
    }
    if format == "jwk" {
        return Ok(Form::Json(as_json(ctx, &known)?));
    }
    let bytes = match (&known.what, format, known.what.is_private()) {
        (What::Bytes(bytes, _), "raw", _) => Some(bytes.to_vec()),
        (What::Rsa(key), "spki", false) => Some(key.to_public()),
        (What::Rsa(key), "pkcs8", true) => key.to_private(),
        (What::Curve(key), "raw", false) => Some(key.to_raw()),
        (What::Curve(key), "spki", false) => Some(key.to_public()),
        (What::Curve(key), "pkcs8", true) => key.to_private(),
        (What::Bytes(..), ..) | (What::Rsa(_), "raw", _) => {
            return fail(ctx, "NotSupportedError", "a key cannot be written as that");
        }
        _ => {
            return fail(
                ctx,
                "InvalidAccessError",
                "that is for the other of the two",
            );
        }
    };
    match bytes {
        Some(bytes) => Ok(Form::Bytes(bytes)),
        None => fail(ctx, "OperationError", "the key cannot be written"),
    }
}

fn as_json(ctx: &mut Context, known: &Secret) -> JsResult<JsValue> {
    let len = match &known.what {
        What::Bytes(bytes, _) => bytes.len(),
        _ => 0,
    };
    let mut parts: Vec<(&str, JsValue)> = Vec::new();
    if let Some(alg) = short_name(known.of, len).filter(|_| !matches!(known.of, For::Ecdsa(_))) {
        parts.push(("alg", JsString::from(alg.as_str()).into()));
    }
    let uses = known.uses.iter().map(|u| js_string!(*u).into());
    let uses = JsArray::from_iter(uses, ctx);
    parts.extend([("ext", true.into()), ("key_ops", uses.into())]);
    let text = |bytes: &[u8]| JsValue::from(JsString::from(to_url(bytes).as_str()));
    match &known.what {
        What::Bytes(bytes, _) => {
            parts.extend([("k", text(bytes)), ("kty", js_string!("oct").into())]);
        }
        What::Rsa(key) => {
            let kind = js_string!("RSA").into();
            parts.extend([("kty", kind), ("n", text(&key.n)), ("e", text(&key.e))]);
            if let Some(own) = &key.own {
                let all = [
                    ("d", &own.d),
                    ("p", &own.p),
                    ("q", &own.q),
                    ("dp", &own.dp),
                    ("dq", &own.dq),
                    ("qi", &own.qi),
                ];
                parts.extend(all.map(|(name, bytes)| (name, text(bytes))));
            }
        }
        What::Curve(key) => {
            let name = js_string!(key.of.name()).into();
            parts.extend([("kty", js_string!("EC").into()), ("crv", name)]);
            parts.extend([("x", text(&key.x)), ("y", text(&key.y))]);
            parts.extend(key.d.as_ref().map(|d| ("d", text(d))));
        }
    }
    // The members of a dictionary come in the order of their names.
    parts.sort_by_key(|p| p.0);
    let mut out = ObjectInitializer::new(ctx);
    for (name, v) in parts {
        out.property(JsString::from(name), v, Attribute::all());
    }
    Ok(out.build().into())
}

pub(in super::super) fn export(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    at: H<CryptoKey>,
) -> JsResult<JsValue> {
    let v = match form(ctx, page, format, at)? {
        Form::Bytes(bytes) => buffer(ctx, bytes)?,
        Form::Json(v) => v,
    };
    resolved(ctx, v)
}

/// A key as bytes that can be hidden.
pub fn written(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    format: &str,
    at: H<CryptoKey>,
) -> JsResult<Vec<u8>> {
    match form(ctx, page, format, at)? {
        Form::Bytes(bytes) => Ok(bytes),
        Form::Json(v) => Ok(super::super::fetch::to_json(ctx, page, v)?.into_bytes()),
    }
}

pub(in super::super) fn generate(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    extractable: bool,
    asked: &[String],
) -> JsResult<JsValue> {
    let of = for_of(ctx, algorithm)?;
    let bits = match of {
        For::Signing(hash) => bits_of(ctx, algorithm, hash)?,
        For::Aes(_) => aes_bits(ctx, algorithm)?,
        For::Rsa(..) | For::Ecdsa(_) | For::Ecdh(_) => {
            return two(ctx, page, algorithm, of, extractable, asked);
        }
        For::Pbkdf2 | For::Hkdf => return unknown(ctx),
    };
    let uses = uses_of(ctx, of.uses(false), asked)?;
    if uses.is_empty() {
        return fail(ctx, "SyntaxError", "a key has to be of some use");
    }
    let bytes = some_by_chance(ctx, page, bits.div_ceil(8))?;
    let secret = Secret {
        of,
        what: What::Bytes(bytes.into(), bits),
        extractable,
        uses,
    };
    let key = keep(ctx, page, secret)?;
    resolved(ctx, key)
}

/// A public key and the private one that belongs to it.
fn two(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    algorithm: &JsValue,
    of: For,
    extractable: bool,
    asked: &[String],
) -> JsResult<JsValue> {
    let (open, own) = (of.uses(false), of.uses(true));
    let all = uses_of(ctx, &[open, own].concat(), asked)?;
    let those = |of: &[&str]| all.iter().copied().filter(|u| of.contains(u)).collect();
    let (open, own): (Vec<_>, Vec<_>) = (those(open), those(own));
    let (public, private) = match of {
        For::Rsa(..) => {
            let bits = number_in(ctx, algorithm, "modulusLength")?.unwrap_or(0);
            let e = super::bytes_in(ctx, algorithm, "publicExponent")?;
            let small = |e: &[u8]| {
                e.iter()
                    .try_fold(0u32, |n, b| n.checked_mul(256)?.checked_add(u32::from(*b)))
            };
            let made = match small(&e) {
                Some(e) if bits <= MOST_MADE => Rsa::made(bits, e, &mut by_chance(page)),
                _ => None,
            };
            let Some(key) = made else {
                return fail(ctx, "OperationError", "such a key cannot be made");
            };
            let mut public = key.clone();
            public.own = None;
            (What::Rsa(public.into()), What::Rsa(key.into()))
        }
        For::Ecdsa(curve) | For::Ecdh(curve) => {
            let Some(key) = Pair::made(curve, &mut by_chance(page)) else {
                return fail(ctx, "OperationError", "such a key cannot be made");
            };
            let mut public = key.clone();
            public.d = None;
            (What::Curve(public.into()), What::Curve(key.into()))
        }
        _ => return unknown(ctx),
    };
    if own.is_empty() {
        return fail(ctx, "SyntaxError", "a key has to be of some use");
    }
    let secret = |what, extractable, uses| Secret {
        of,
        what,
        extractable,
        uses,
    };
    let public = keep(ctx, page, secret(public, true, open))?;
    let private = keep(ctx, page, secret(private, extractable, own))?;
    let mut both = ObjectInitializer::new(ctx);
    both.property(js_string!("publicKey"), public, Attribute::all());
    both.property(js_string!("privateKey"), private, Attribute::all());
    let both = both.build();
    resolved(ctx, both)
}
