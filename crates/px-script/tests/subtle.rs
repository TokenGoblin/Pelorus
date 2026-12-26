//! `crypto.subtle`: what a page is given, against what another implementation gave for the
//! same script (Node 22, whose keys are OpenSSL's).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod page;

use page::Page;

const SCRIPT: &str = r#"
const s = crypto.subtle, hex = b => [...new Uint8Array(b)].map(x => x.toString(16).padStart(2, '0')).join('');
const t = x => new TextEncoder().encode(x), fails = p => p.then(() => log('fine'), e => log(e.name));
(async () => {
  // Every length there is an edge at, one hash of all the answers.
  for (const h of ['SHA-1', 'sha-256', 'SHA-384', { name: 'SHA-512' }]) {
    const all = [];
    for (const n of [0, 1, 55, 56, 63, 64, 65, 111, 112, 119, 127, 128, 129, 1000])
      all.push(...new Uint8Array(await s.digest(h, new Uint8Array(n).map((_, i) => i * 7 + n))));
    log(hex(await s.digest('SHA-256', new Uint8Array(all))).slice(0, 16));
  }
  log(hex(await s.digest('SHA-256', t('abc'))));
  log(hex(await s.digest('SHA-1', t('abc').buffer)));
  // What a sign-in of the OAuth kind does (RFC 7636, appendix B).
  const made = await s.digest('SHA-256', t('dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk'));
  log(btoa(String.fromCharCode(...new Uint8Array(made))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, ''));
  // Keyed digests, with keys longer and shorter than a block.
  for (const [hash, n] of [['SHA-1', 3], ['SHA-256', 200], ['SHA-384', 128], ['SHA-512', 129]]) {
    const k = await s.importKey('raw', new Uint8Array(n).fill(5), { name: 'HMAC', hash }, true, ['verify', 'sign']);
    const m = await s.sign('HMAC', k, t('Hi There'));
    log(hex(m).slice(0, 16), await s.verify({ name: 'hmac' }, k, m, t('Hi There')), await s.verify('HMAC', k, m, t('Hi there')),
      await s.verify('HMAC', k, new Uint8Array(3), t('Hi There')));
    log(k.type, k.extractable, JSON.stringify(k.algorithm), k.usages.join());
  }
  const j = await s.importKey('jwk', { kty: 'oct', k: 'AQID-_8', alg: 'HS256', ext: true }, { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
  log(hex(await s.exportKey('raw', j)), JSON.stringify(await s.exportKey('jwk', j)));
  const g = await s.generateKey({ name: 'HMAC', hash: 'SHA-512' }, true, ['sign']);
  log(g.algorithm.length, (await s.exportKey('raw', g)).byteLength, g instanceof CryptoKey);
  // Keys out of a password.
  const p = await s.importKey('raw', t('password'), 'PBKDF2', false, ['deriveBits']);
  for (const [hash, n] of [['SHA-1', 160], ['SHA-256', 512], ['SHA-512', 1024]])
    log(hex(await s.deriveBits({ name: 'PBKDF2', hash, salt: t('salt'), iterations: 20 }, p, n)).slice(-20));
  const q = await s.importKey('raw', new Uint8Array(22).fill(11), 'HKDF', false, ['deriveBits']);
  log(hex(await s.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: t('x') }, q, 336)));
  // What cannot be.
  await fails(s.digest('MD5', t('')));
  await fails(s.digest({}, t('')));
  await fails(s.digest('SHA-256', 'text'));
  await fails(s.importKey('raw', t('k'), { name: 'HMAC', hash: 'SHA-256' }, true, []));
  await fails(s.importKey('raw', t('k'), { name: 'HMAC', hash: 'SHA-256' }, true, ['encrypt']));
  await fails(s.importKey('raw', t('k'), { name: 'HMAC', hash: 'SHA-256' }, true, ['dance']));
  await fails(s.importKey('raw', t(''), { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']));
  await fails(s.importKey('raw', t('k'), 'PBKDF2', true, ['deriveBits']));
  await fails(s.importKey('jwk', { kty: 'RSA' }, { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']));
  await fails(s.verify('HMAC', j, t(''), t('')));
  await fails(s.sign('HMAC', p, t('')));
  await fails(s.exportKey('raw', await s.importKey('raw', t('k'), { name: 'HMAC', hash: 'SHA-1' }, false, ['sign'])));
  await fails(s.deriveBits({ name: 'PBKDF2', hash: 'SHA-1', salt: t(''), iterations: 0 }, p, 160));
  await fails(s.deriveBits({ name: 'HKDF', hash: 'SHA-1', salt: t(''), info: t('') }, q, 8 * 20 * 256));
  log('end');
})().catch(e => log('threw ' + e));
"#;

const ANSWERS: &[&str] = &[
    "47de521bee01110a",
    "89a08fbff4f64923",
    "ca2b33c8354e9068",
    "23ed3dbae54ef33a",
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    "a9993e364706816aba3e25717850c26c9cd0d89d",
    "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
    "ac2b372a2ac0d13f true false false",
    r#"secret true {"name":"HMAC","hash":{"name":"SHA-1"},"length":24} sign,verify"#,
    "0b3115c8cf7592b2 true false false",
    r#"secret true {"name":"HMAC","hash":{"name":"SHA-256"},"length":1600} sign,verify"#,
    "fe51868a97ac879d true false false",
    r#"secret true {"name":"HMAC","hash":{"name":"SHA-384"},"length":1024} sign,verify"#,
    "d6f8455381541e3d true false false",
    r#"secret true {"name":"HMAC","hash":{"name":"SHA-512"},"length":1032} sign,verify"#,
    r#"010203fbff {"alg":"HS256","ext":true,"k":"AQID-_8","key_ops":["sign"],"kty":"oct"}"#,
    "1024 128 true",
    "05716cf705ec621caab1",
    "548be5154147652c8f73",
    "727f65db59f6299d5aa6",
    "e0dd2aa61efc6125d29b9a88ae40d7091bd985370ada84298891ea957585fe91faf079b206b586d59ca8",
    "NotSupportedError",
    "TypeError",
    "TypeError",
    "SyntaxError",
    "SyntaxError",
    "TypeError",
    "DataError",
    "SyntaxError",
    "DataError",
    "InvalidAccessError",
    "InvalidAccessError",
    "InvalidAccessError",
    "OperationError",
    "OperationError",
    "end",
];

/// Run a script and give what it logged once nothing is left to do.
fn says(js: &str) -> String {
    let mut p = Page::new("<p>text");
    p.run("var out = []; var log = (...all) => { out.push(all.join(' ')) }");
    let done = p.run(js);
    assert!(!done.starts_with("threw"), "{done}");
    while p.host.step() == px_script::Step::Ran {}
    p.run("out.join(' ')")
}

#[test]
fn digests_and_keys_are_what_others_give() {
    let says = says(SCRIPT);
    assert_eq!(says, ANSWERS.join(" "));
}

#[test]
fn what_is_missing_says_so() {
    let says = says(
        "const s = crypto.subtle; log(s === crypto.subtle);
         for (const f of [s.digest('MD5', new Uint8Array), s.generateKey('Ed25519', true, ['sign']),
             s.importKey('raw', new Uint8Array(32), {name: 'X25519'}, true, []),
             s.generateKey('RSAES-PKCS1-v1_5', true, [])])
           f.catch(e => log(e.name));
         try { new SubtleCrypto } catch (e) { log(e.name) }",
    );
    let four = ["NotSupportedError"; 4].join(" ");
    assert_eq!(says, format!("true TypeError {four}"));
}
