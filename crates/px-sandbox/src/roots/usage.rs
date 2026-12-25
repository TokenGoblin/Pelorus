//! What Windows trusts a root for.
//!
//! The store has roots in it that vouch for programs, for the time or for mail, and roots
//! that Windows has stopped trusting for new certificates. None of that is in the certificate:
//! it is in what the store has beside it. Windows goes by it whenever it builds a chain.

use std::ffi::{CStr, c_char};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CRYPT_E_NOT_FOUND, GetLastError, SetLastError};
use windows_sys::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_DISALLOWED_ENHKEY_USAGE_PROP_ID, CERT_DISALLOWED_FILETIME_PROP_ID,
    CERT_NOT_BEFORE_ENHKEY_USAGE_PROP_ID, CERT_NOT_BEFORE_FILETIME_PROP_ID, CTL_USAGE,
    CertGetCertificateContextProperty, CertGetEnhancedKeyUsage,
};

/// "The server of a site", as a name and as it is written in a certificate.
const SERVER: &CStr = c"1.3.6.1.5.5.7.3.1";
const SERVER_DER: &[u8] = &[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
/// "Anything".
const ANY: &CStr = c"2.5.29.37.0";
const ANY_DER: &[u8] = &[0x06, 0x04, 0x55, 0x1d, 0x25, 0x00];

/// No certificate of a server is good for longer, so of those that were made before a day
/// this long ago none is good any more.
const LONGEST: Duration = Duration::from_secs(398 * 24 * 60 * 60);
/// From the first day that Windows counts from to the first that everybody else does.
const SINCE_1601: Duration = Duration::from_secs(11_644_473_600);

/// Whether Windows takes this root for the server of a site.
///
/// # Safety
///
/// `context` is a live certificate context.
pub(super) unsafe fn serves(context: *const CERT_CONTEXT) -> bool {
    // SAFETY: the caller's promise, for each of these.
    let (said, not_from, new_not_from) = unsafe {
        (
            for_servers(context),
            since(
                context,
                CERT_DISALLOWED_FILETIME_PROP_ID,
                CERT_DISALLOWED_ENHKEY_USAGE_PROP_ID,
            ),
            since(
                context,
                CERT_NOT_BEFORE_FILETIME_PROP_ID,
                CERT_NOT_BEFORE_ENHKEY_USAGE_PROP_ID,
            ),
        )
    };
    let now = SystemTime::now();
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default() + SINCE_1601;
    said && not_from.is_none_or(|t| now < t) && new_not_from.is_none_or(|t| now < t + LONGEST)
}

/// Whether servers are among what it is for, by the certificate and by the store.
///
/// # Safety
///
/// `context` is a live certificate context.
unsafe fn for_servers(context: *const CERT_CONTEXT) -> bool {
    let mut size = 0u32;
    // SAFETY: a live context by the caller's promise, and a null buffer, which asks for the
    // size alone.
    let ok = unsafe { CertGetEnhancedKeyUsage(context, 0, std::ptr::null_mut(), &raw mut size) };
    let words = (size as usize).div_ceil(size_of::<usize>());
    if ok == 0 || size_of::<CTL_USAGE>() > words * size_of::<usize>() {
        return false;
    }
    // Words, for a list of pointers begins at one.
    let mut buffer = vec![0usize; words];
    let usage = buffer.as_mut_ptr().cast::<CTL_USAGE>();
    // SAFETY: `buffer` is as large as was asked for, aligned as its first field and longer
    // than one of them. The last error is set apart from the call, since an answer without
    // any usage is told apart by it.
    let (ok, why) = unsafe {
        SetLastError(0);
        let ok = CertGetEnhancedKeyUsage(context, 0, usage, &raw mut size);
        (ok, GetLastError())
    };
    if ok == 0 {
        return false;
    }
    // SAFETY: the call has filled it in.
    let (count, names) = unsafe {
        (
            (*usage).cUsageIdentifier as usize,
            (*usage).rgpszUsageIdentifier,
        )
    };
    if count == 0 || names.is_null() {
        // Nothing said is everything, and an empty list is nothing.
        return why == CRYPT_E_NOT_FOUND.cast_unsigned();
    }
    (0..count).any(|i| {
        // SAFETY: `names` has `count` pointers, each to a text that ends in a zero, all of
        // them in `buffer`.
        let name = unsafe { CStr::from_ptr((*names.add(i)).cast::<c_char>()) };
        name == SERVER || name == ANY
    })
}

/// When something that the store says of it begins, if it says so of servers. `date` is the
/// property with the day and `whom` the one with whom it is about.
///
/// # Safety
///
/// `context` is a live certificate context.
unsafe fn since(context: *const CERT_CONTEXT, date: u32, whom: u32) -> Option<Duration> {
    // SAFETY: the caller's promise.
    let (date, whom) = unsafe { (property(context, date)?, property(context, whom)) };
    let about = |der: &[u8], name: &[u8]| der.windows(name.len()).any(|w| w == name);
    // Without a list it is about everybody.
    if whom.is_some_and(|w| !about(&w, SERVER_DER) && !about(&w, ANY_DER)) {
        return None;
    }
    // A FILETIME: hundreds of nanoseconds, the low half first. An empty one is "always".
    let ticks = date
        .first_chunk::<8>()
        .map_or(0, |b| u64::from_le_bytes(*b));
    Some(Duration::from_micros(ticks / 10))
}

/// What the store has beside it by this number.
///
/// # Safety
///
/// `context` is a live certificate context.
unsafe fn property(context: *const CERT_CONTEXT, id: u32) -> Option<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: a live context by the caller's promise, and a null buffer, which asks for the
    // size alone.
    let there = unsafe {
        CertGetCertificateContextProperty(context, id, std::ptr::null_mut(), &raw mut size)
    };
    if there == 0 {
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    // SAFETY: `bytes` has `size` writable bytes, which is what is said to the call.
    let there = unsafe {
        CertGetCertificateContextProperty(context, id, bytes.as_mut_ptr().cast(), &raw mut size)
    };
    bytes.truncate(size as usize);
    (there != 0).then_some(bytes)
}
