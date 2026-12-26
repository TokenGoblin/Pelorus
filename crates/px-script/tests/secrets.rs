//! `crypto.subtle`: what is hidden, signed and agreed on, against what another implementation
//! gave for the same script (Node 22, whose keys are OpenSSL's), and with what it made (ADR 132).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod page;

use page::Page;

/// Made for this test, and of no use to anybody.
const GIVEN: &str = r#"
const RSA_PUBLIC = '30819f300d06092a864886f70d010101050003818d0030818902818100bf1172e5e95872f9db68d079799c5152' +
  'a7a8ebebaf6e999aedbd2c8047c8f1378c2bf4ffbe6992ba1de8d0bf14e7c3d1c211e161c3816cc2f57e83c6b3' +
  '875934a590344be354d4a6938c43afa26a9f138d9033d1add747cc7db394bdac2e265d59ba33a060a1c3863e38' +
  'a7b329199d1ddf28cf79acad3693d7290fdd066c386b0203010001';
const RSA_PRIVATE = '30820277020100300d06092a864886f70d0101010500048202613082025d02010002818100bf1172e5e95872f9' +
  'db68d079799c5152a7a8ebebaf6e999aedbd2c8047c8f1378c2bf4ffbe6992ba1de8d0bf14e7c3d1c211e161c3' +
  '816cc2f57e83c6b3875934a590344be354d4a6938c43afa26a9f138d9033d1add747cc7db394bdac2e265d59ba' +
  '33a060a1c3863e38a7b329199d1ddf28cf79acad3693d7290fdd066c386b020301000102818100be940fefe56d' +
  '54d98591298850d5ab83ef399d802b2efd45bc6659b1e66836b9fa358a1d6176fa646c1ae1c4067d1a23ea185d' +
  '9f5f1b84397e16e027dcc05f2757a2facbdd78b8afdb2652d76857d2095ddf0d66d2c883fef040f2f3339980f9' +
  'f44b89d6328a026402fa2805ad529b68185de92aed5994709454f8317176e409024100fdfa34e14ae02811034d' +
  'd878c561d6de4fd404172f1fd3e63a87ff534e6480a04b36ffcf4b1b399326e2979ee0ce6c1460d130edafc86c' +
  '7fbadbdf89c40bee77024100c096fca0eea24e316912afb1ce0cc76f8cdd631d23e1dbc8938e22804083d8a0cb' +
  'ce319ae7ce81f7dd14e49110596995ae04b6ee0e59ab8906cc9cecb0cefead024100e410242012be8afc0bfd81' +
  '5fa1cf23c569e5b6eea2b06ff593a5bfcf2cdbeeed01dd9784abaafcde78d28cd86c82b066f431a5402ad34d2a' +
  'bdbee752acab122d0240241dac6e7991d25c0dba455c70a990d4e873b3dc891817e13b5a9239bedf7ac65cb1e4' +
  '378a74fd867fdd2527d70b0d73d65867fda88f444dc40aa6faf4053d590240345672a36d6dcf576232481f8b82' +
  '101c345e04f16e904d8fce3d374c9c965f6bc41001d6e20ab0043f4fb5bb3ccae2c16af48f9c215ebd5bc9dc9b' +
  '37f40cd7dc';
const HIDDEN = '75fa2477d2daafac0b3a35736e51d967557e80808a803dd254fd21bdbc70f16dea2858face53554cdf324f73e8' +
  'aa9e76913f593e417d054f5657ec3acdadd5490a202d618bd6d4734ea0d9d2c9e548f83a32e73839ce56e6f8ba' +
  '876556ae2a6e4e08fc353704f9278e2c53120414f00c57a3861f83a76652025c4f0e2b7870e9';
const OLDER = '276864ca8b180f888f291d6c7a946de284c38831b9b830e36886357b2dd18e802a2f3cdc9c1325818630a6b0d9' +
  '6145156bbfddda302af23fea9fb6dac3c85fd8f9791929e1d1288b6c0e190a776fe3df3af6592ee2fff06d9d36' +
  'e1e5101527491e20334eb41564ca49461aae3a10364ffe54d0252b0f1a9ebed1c06915480cd1';
const SALTED = '647161a49b2a00ff4a1aebc9733ec3325298fde04d7ebbb87e629a768c29e7cdeec76c0323b3beb8c4b5fa2f14' +
  '9e4b71858b0287ea3ae5fb6a98abeea6d63ed7205fb179187d5d183e3cbbf63537c5f407e5d8cf7e5054a6cd71' +
  '638e7c67abed7e1a6c5a77ce829d8fca6aa71586a9921e3a4c186c16a6a9803d18228e9c4fa4';
const CURVES = [
  ['P-256', 'kGiwt67dbaT8lPbIxOAy4_ckvi7X9BThbzkWKaqBLwo',
    'uAgz6dOq5Lr8wnTic928bONYlljbUnnReNGFQyLcjeA',
    'IpaMwPYhZ1xDnYtfhYhBpI4V7jXL7uXXc_iD24N9S58',
    'dea7f29e989921d45edd79ca719cfb76790b8576a5d7f287a62664357c61a0b89376abbf44d1f57f5b5931bf37' +
  '6969e2fca72b028e9d4a20fecde19cd05df730'],
  ['P-384', 'FzgXHDceAWZ57s3PsBHodZoiK57cBY5saVnhFPtA1NWGd7TWcuN2oF8z-3LzTR85',
    '6uvHHnIfXdS18Pw9WkZwLyqeJVUpvIsvUMvHHLn8D1XfU5cwUHkRFTnPSgM_FUy9',
    '1fC6Zz6h2hzBLcaOtE6pvuVO6fxKOs7IbIvPhkkQZ6DRuM8wBRkmUIGzAbA9eFNH',
    '4508efd9bcfc74dac638bc83a79cf3ddaffbd5de7ca3f3f5271478ffea48bf5ffbcd4b0dde1efef4a1d8015e04' +
  '463e175ff236e7cf0a84d4b925ac36a59b0d8d0442574d68e924bd9e421dd40d80cc94e2ba48d63febdc6a2837' +
  '4e74af6c80be'],
  ['P-521', 'AfAlyzHexc4QlgYrWqzspLPKbIcBmofbYneI2pU2WM82DKYLRJtam0YqlVgBoAuXop1QnD9JgUIjGd7sjnSNx4DT',
    'ABymZX6FDDgQhfBHqzTbtmDy-5G4sQS52BQaQ_SOoCxS90uStDy0i_jbZowVJcKLBvgTqcl8O6JKqkj53IAiNliL',
    'AaqM3Xr5MMWHtznUwHY6DRVp11x0MwjuoMa4mcHEkqImjfICP6gAuSGqLvwAIFrv6I8xjFbaE-DV7WYT_syEEaii',
    '015c92996695eb4f0ae037e3d6d1ecc8394c3ba269e9362242db496cb3552f56ac61cf8ee02b661a9eb2c0ca42' +
  'cb9865fa44398fa89bdc72e841d0be8c3089ec0d5201ee2d09ce3d86f9d104ee53819aa26e565040979b41fcbe' +
  'ff695a70d7278916b74d107e38316fb1c50169afc7f9153f5e4e23fe0d5730ea64dd8cbf22138c18af89'],
];
"#;

const SCRIPT: &str = r#"
const s = crypto.subtle, hex = b => [...new Uint8Array(b)].map(x => x.toString(16).padStart(2, '0')).join('');
const un = h => Uint8Array.from(h.match(/../g) || [], x => parseInt(x, 16));
const t = x => new TextEncoder().encode(x), some = (n, by) => Uint8Array.from({ length: n }, (_, i) => i * by + n);
const what = k => [k.type, k.extractable, k.algorithm.name, k.usages.join('+') || '-'].join('/');
const tries = async p => { try { return await p } catch (e) { return e.name } };
(async () => {
  // The standard's own example (FIPS 197, appendix C): one block, with nothing to begin with.
  for (const n of [16, 24, 32]) {
    const k = await s.importKey('raw', some(n, 1).map((_, i) => i), 'AES-CBC', true, ['encrypt']);
    const block = un('00112233445566778899aabbccddeeff');
    log(hex(await s.encrypt({ name: 'AES-CBC', iv: new Uint8Array(16) }, k, block)).slice(0, 32));
  }
  // Every way, at the lengths where something ends, and the whole of it as one sum.
  for (const name of ['AES-CBC', 'AES-CTR', 'AES-GCM']) {
    const all = [];
    for (const n of [0, 1, 15, 16, 17, 127, 128, 129, 300]) {
      const k = await s.importKey('raw', some([16, 24, 32][n % 3], 7), name, true, ['encrypt', 'decrypt']);
      const p = { name, iv: some(name == 'AES-GCM' && n % 2 ? 12 : 16, 3), counter: some(16, 255).fill(255, 8), length: 64, additionalData: some(n % 40, 5) };
      const hidden = await s.encrypt(p, k, some(n, 11));
      all.push(...new Uint8Array(hidden));
      if (hex(await s.decrypt(p, k, hidden)) != hex(some(n, 11))) log('not the same', name, n);
    }
    log(name, all.length, hex(await s.digest('SHA-256', new Uint8Array(all))).slice(0, 16));
  }
  // What somebody changed is not shown.
  const g = await s.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);
  const c = new Uint8Array(await s.encrypt({ name: 'AES-GCM', iv: some(12, 1) }, g, t('4111')));
  c[1] ^= 1;
  log(await tries(s.decrypt({ name: 'AES-GCM', iv: some(12, 1) }, g, c)), what(g), JSON.stringify(g.algorithm));
  // A key hidden with another (RFC 3394, 4.1).
  const kw = await s.importKey('raw', un('000102030405060708090A0B0C0D0E0F'), 'AES-KW', false, ['wrapKey', 'unwrapKey']);
  const inner = await s.importKey('raw', un('00112233445566778899AABBCCDDEEFF'), 'AES-GCM', true, ['encrypt']);
  const wrapped = await s.wrapKey('raw', inner, kw, 'AES-KW');
  log(hex(wrapped), hex(await s.exportKey('raw', await s.unwrapKey('raw', wrapped, kw, 'AES-KW', 'AES-GCM', true, ['encrypt']))));

  // What a shop does with a card: hide it with a key made for that, and that one with the
  // public key of who takes the payment, which opens both.
  const pay = { name: 'RSA-OAEP', hash: 'SHA-256' };
  const open = await s.importKey('spki', un(RSA_PUBLIC), pay, true, ['encrypt', 'wrapKey']);
  const own = await s.importKey('pkcs8', un(RSA_PRIVATE), pay, true, ['decrypt', 'unwrapKey']);
  const once = await s.generateKey({ name: 'AES-GCM', length: 128 }, true, ['encrypt', 'decrypt']);
  const card = await s.encrypt({ name: 'AES-GCM', iv: some(12, 9) }, once, t('4111 1111 1111 1111'));
  const sent = await s.wrapKey('raw', once, open, pay);
  const got = await s.unwrapKey('raw', sent, own, pay, 'AES-GCM', false, ['decrypt']);
  log(sent.byteLength, new TextDecoder().decode(await s.decrypt({ name: 'AES-GCM', iv: some(12, 9) }, got, card)));
  log(new TextDecoder().decode(await s.decrypt({ ...pay, label: t('L') }, own, un(HIDDEN))), await tries(s.decrypt(pay, own, un(HIDDEN))));
  log(what(open), open.algorithm.modulusLength, open.algorithm.publicExponent.join(), what(own));
  log(hex(await s.exportKey('spki', open)) == RSA_PUBLIC, hex(await s.exportKey('pkcs8', own)) == RSA_PRIVATE);

  // What a sign-in does: is this from who it says?
  for (const [name, hash, by] of [['RSASSA-PKCS1-v1_5', 'SHA-256', OLDER], ['RSA-PSS', 'SHA-384', SALTED]]) {
    const p = { name, hash, saltLength: 32 };
    const jwk = await s.exportKey('jwk', open);
    delete jwk.alg; delete jwk.key_ops;
    const k = await s.importKey('jwk', jwk, p, false, ['verify']);
    const mine = await s.importKey('pkcs8', un(RSA_PRIVATE), p, false, ['sign']);
    const signed = await s.sign(p, mine, t('who'));
    log(await s.verify(p, k, un(by), t('who')), await s.verify(p, k, un(by), t('why')), await s.verify(p, k, signed, t('who')),
      name == 'RSA-PSS' || hex(signed) == by, await s.verify(p, k, un(by).fill(255), t('who')));
  }
  for (const [namedCurve, x, y, d, by] of CURVES) {
    const p = { name: 'ECDSA', namedCurve, hash: 'SHA-256' }, jwk = { kty: 'EC', crv: namedCurve, x, y, ext: true };
    const k = await s.importKey('jwk', jwk, p, true, ['verify']);
    const mine = await s.importKey('jwk', { ...jwk, d }, p, true, ['sign']);
    const signed = await s.sign(p, mine, t('who'));
    log(await s.verify(p, k, un(by), t('who')), await s.verify(p, k, un(by), t('why')), await s.verify(p, k, signed, t('who')),
      await s.verify(p, k, new Uint8Array(signed.byteLength), t('who')), signed.byteLength);
    log(hex(await s.digest('SHA-256', await s.exportKey('pkcs8', mine))).slice(0, 16), hex(await s.exportKey('raw', k)).length);
    const off = await s.exportKey('raw', k);
    new Uint8Array(off)[9] ^= 1;
    log(await tries(s.importKey('raw', off, p, true, ['verify'])));
    // A secret that two make together.
    const of = { name: 'ECDH', namedCurve }, pair = await s.generateKey(of, false, ['deriveBits', 'deriveKey']);
    const other = await s.importKey('jwk', { ...jwk, d }, of, false, ['deriveBits']);
    const others = await s.importKey('jwk', jwk, of, false, []);
    const one = await s.deriveBits({ ...of, public: others }, pair.privateKey, 256);
    log(hex(one) == hex(await s.deriveBits({ ...of, public: pair.publicKey }, other, 256)), what(pair.publicKey), what(pair.privateKey));
    log(hex(await s.deriveBits({ ...of, public: others }, other, null)).slice(0, 16));
    const k2 = await s.deriveKey({ ...of, public: others }, pair.privateKey, { name: 'AES-GCM', length: 256 }, true, ['encrypt']);
    log(hex(await s.exportKey('raw', k2)) == hex(one));
  }
  // Made here, and good for something.
  const made = await s.generateKey({ name: 'RSA-PSS', modulusLength: 1024, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-1' }, false, ['sign', 'verify']);
  const by = { name: 'RSA-PSS', saltLength: 20 }, signed = await s.sign(by, made.privateKey, t('a'));
  log(what(made.publicKey), what(made.privateKey), await s.verify(by, made.publicKey, signed, t('a')), await s.verify(by, made.publicKey, signed, t('b')));
  // A key can be kept: a copy of one that is not to be given back is none either.
  const copy = structuredClone({ k: g }).k;
  log(copy instanceof CryptoKey, copy !== g, what(copy), await tries(s.exportKey('raw', copy)));
  log(new TextDecoder().decode(await s.decrypt({ name: 'AES-GCM', iv: some(12, 1) }, g, await s.encrypt({ name: 'AES-GCM', iv: some(12, 1) }, copy, t('kept')))));
  // What is refused.
  const aes = { name: 'AES-CBC', iv: new Uint8Array(16) }, k = await s.importKey('raw', some(16, 1), aes, true, ['encrypt']);
  for (const f of [() => s.encrypt(aes, k), () => s.decrypt(aes, k, t('')), () => s.encrypt({ name: 'AES-CBC' }, k, t('')), () => s.encrypt({ ...aes, iv: t('') }, k, t('')),
    () => s.encrypt({ name: 'AES-GCM', iv: t('') }, k, t('')), () => s.importKey('zz', t(''), aes, true, ['encrypt']), () => s.importKey('raw', t(''), aes, true, ['encrypt']),
    () => s.importKey('raw', some(16, 1), aes, true, []), () => s.importKey('raw', some(16, 1), aes, true, ['sign']), () => s.importKey('raw', some(16, 1), 'DES', true, ['sign']),
    () => s.importKey('spki', un(RSA_PRIVATE), pay, true, ['encrypt']), () => s.exportKey('pkcs8', open), () => s.exportKey('raw', open),
    () => s.generateKey({ name: 'AES-CBC', length: 129 }, true, ['encrypt']), () => s.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']),
    () => s.generateKey({ name: 'ECDSA', namedCurve: 'P-1' }, true, ['sign']), () => s.encrypt(pay, open, some(200, 1))])
    log(await tries(f()));
  log('end');
})().catch(e => log('threw', e.name, e.message));
"#;

const ANSWERS: &str = "\
69c4e0d86a7b0430d8cdb78070b4c55a
dda97ca4864cdfe06eaf70a0ec0d7191
8ea2b7ca516745bfeafc49904b496089
AES-CBC 832 3d075221dd58f812
AES-CTR 733 d5c646db542a0e6e
AES-GCM 877 6aba4ff9f65b00fe
OperationError secret/false/AES-GCM/encrypt+decrypt {\"name\":\"AES-GCM\",\"length\":256}
1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5 00112233445566778899aabbccddeeff
128 4111 1111 1111 1111
from another OperationError
public/true/RSA-OAEP/encrypt+wrapKey 1024 1,0,1 private/true/RSA-OAEP/decrypt+unwrapKey
true true
true false true true false
true false true true false
true false true false 64
b98ca0cf8844fce3 130
DataError
true public/true/ECDH/- private/false/ECDH/deriveKey+deriveBits
264eb39df372e373
true
true false true false 96
7cd98438dca6ffb3 194
DataError
true public/true/ECDH/- private/false/ECDH/deriveKey+deriveBits
ac7581feb1b74401
true
true false true false 132
8309e154d9c4c602 266
DataError
true public/true/ECDH/- private/false/ECDH/deriveKey+deriveBits
007ba82c15e419a9
true
public/true/RSA-PSS/verify private/false/RSA-PSS/sign true false
true true secret/false/AES-GCM/encrypt+decrypt InvalidAccessError
kept
TypeError
InvalidAccessError
TypeError
OperationError
InvalidAccessError
TypeError
DataError
SyntaxError
SyntaxError
NotSupportedError
DataError
InvalidAccessError
NotSupportedError
OperationError
SyntaxError
NotSupportedError
OperationError
end";

#[test]
fn what_is_hidden_and_signed_is_what_others_make() {
    page::CHANCE.set(1);
    let mut p = Page::new("<p>text");
    p.run("var out = []; var log = (...all) => { out.push(all.join(' ')) }");
    let done = p.run(&format!("{GIVEN}{SCRIPT}"));
    assert!(!done.starts_with("threw"), "{done}");
    while p.host.step() == px_script::Step::Ran {}
    assert_eq!(p.run("out.join('\\n')"), ANSWERS);
}
