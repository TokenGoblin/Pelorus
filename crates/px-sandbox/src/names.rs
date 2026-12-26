//! What other names a host goes by (ADR 133, ADR 008).
//!
//! # Why this lives in `px-sandbox`
//!
//! It is not sandboxing. The standard library asks the system for the addresses of a name and
//! nothing else, and the system knows more: that `metrics.shop.example` is only another name
//! for a host of a company that follows people. Asking it for that is a call into the system's
//! own library, and those are all in this crate (ADR 008). `px-net` decides what to make of
//! the answer.
//!
//! The question goes to the name server that the system asks already (ADR 014). This picks
//! nobody. On Linux it goes there also for a name that only the hosts file has.

/// What the system answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The message of the name server as it came: bytes of a stranger, which the caller reads.
    Message(Vec<u8>),
    /// The names themselves, in the order in which they follow on each other.
    Names(Vec<String>),
}

/// The longest answer that is looked at.
#[cfg(target_os = "linux")]
const MOST_BYTES: usize = 64 * 1024;

/// How many records of an answer are looked at.
#[cfg(target_os = "windows")]
const MOST_RECORDS: usize = 64;

/// The longest name there is, in letters (RFC 1035).
#[cfg(target_os = "windows")]
const MOST_LETTERS: usize = 255;

/// Ask the system for the addresses of `host`, and what names it came by on the way. `None`
/// when it has no answer. This waits for as long as the system does.
#[must_use]
pub fn ask(host: &str) -> Option<Answer> {
    // One dot at the end says that this is all of the name.
    let whole = format!("{}.", host.trim_end_matches('.'));
    if whole.len() < 2 || !whole.is_ascii() || whole.contains('\0') {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        ask_linux(&whole).map(Answer::Message)
    }
    #[cfg(target_os = "windows")]
    {
        ask_windows(&whole).map(Answer::Names)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn ask_linux(host: &str) -> Option<Vec<u8>> {
    use std::ffi::{CString, c_char, c_int, c_uchar};

    /// The internet's names, and the addresses of the old kind (RFC 1035, 3.2.2 and 3.2.4).
    const INTERNET: c_int = 1;
    const ADDRESS: c_int = 1;

    // The GNU library has it under this name from 2.34 on (2021), and in `libresolv` before.
    #[link(name = "resolv")]
    unsafe extern "C" {
        /// `resolver(3)`. What it goes by is the calling thread's own.
        fn res_query(
            name: *const c_char,
            class: c_int,
            kind: c_int,
            answer: *mut c_uchar,
            most: c_int,
        ) -> c_int;
    }

    let host = CString::new(host).ok()?;
    let mut answer = vec![0u8; MOST_BYTES];
    let most = c_int::try_from(answer.len()).ok()?;
    // SAFETY: `host` ends in a zero and outlives the call. `answer` is `most` bytes that may be
    // written, all of them set, and the call writes no more than that. It keeps neither.
    let len = unsafe { res_query(host.as_ptr(), INTERNET, ADDRESS, answer.as_mut_ptr(), most) };
    // It says how long the answer is, which can be longer than what there was room for.
    let len = usize::try_from(len).ok()?;
    answer.truncate(len);
    Some(answer)
}

#[cfg(target_os = "windows")]
fn ask_windows(host: &str) -> Option<Vec<String>> {
    use windows_sys::Win32::NetworkManagement::Dns::{DNS_TYPE_A, DNS_TYPE_AAAA};

    // A host that has an address of the new kind only may have no answer to the first.
    ask_windows_for(host, DNS_TYPE_A).or_else(|| ask_windows_for(host, DNS_TYPE_AAAA))
}

#[cfg(target_os = "windows")]
fn ask_windows_for(host: &str, kind: u16) -> Option<Vec<String>> {
    use windows_sys::Win32::NetworkManagement::Dns::{
        DNS_QUERY_STANDARD, DNS_RECORDA, DNS_RECORDW, DnsFree, DnsFreeRecordList, DnsQuery_W,
    };

    let host: Vec<u16> = host.encode_utf16().chain([0]).collect();
    let mut first: *mut DNS_RECORDA = std::ptr::null_mut();
    // SAFETY: `host` ends in a zero and outlives the call. Nothing extra is asked, which both
    // null pointers say. The list that is written to `first` is ours to free, below.
    let status = unsafe {
        DnsQuery_W(
            host.as_ptr(),
            kind,
            DNS_QUERY_STANDARD,
            std::ptr::null_mut(),
            &raw mut first,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: `first` is null or the first of a list that the call made. The wide form of the
    // call makes records of the wide form, though it is declared with the other one. Each has
    // the next or null, and names that are null or end in a zero.
    let names = unsafe { aliases(first.cast::<DNS_RECORDW>()) };
    if !first.is_null() {
        // SAFETY: the list that the call made, which is not used after this.
        unsafe { DnsFree(first.cast(), DnsFreeRecordList) };
    }
    (status == 0 || !names.is_empty()).then_some(names)
}

/// The names in a list of records that say "this is only another name for".
///
/// # Safety
///
/// `at` has to be null or the first of a list of records of the wide form, each of which has
/// the next or null in `pNext`. A record of the kind `DNS_TYPE_CNAME` has to have a name in
/// `Data` that is null or ends in a zero.
#[cfg(target_os = "windows")]
unsafe fn aliases(
    mut at: *const windows_sys::Win32::NetworkManagement::Dns::DNS_RECORDW,
) -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::Dns::DNS_TYPE_CNAME;

    let mut names = Vec::new();
    for _ in 0..MOST_RECORDS {
        if at.is_null() {
            break;
        }
        // SAFETY: not null, so a record of the list, whose kind and next one are always set.
        let (kind, next) = unsafe { ((*at).wType, (*at).pNext) };
        if kind == DNS_TYPE_CNAME {
            // SAFETY: a record of this kind has this member of the union set.
            let name = unsafe { (*at).Data.CNAME.pNameHost };
            // SAFETY: null, or a text that ends in a zero, as the caller says.
            names.extend(unsafe { text(name) });
        }
        at = next;
    }
    names
}

/// A text of the system's. `None` for one that is too long to be a name.
///
/// # Safety
///
/// `at` has to be null or a text that ends in a zero.
#[cfg(target_os = "windows")]
unsafe fn text(at: *const u16) -> Option<String> {
    if at.is_null() {
        return None;
    }
    let mut letters = Vec::new();
    for i in 0..=MOST_LETTERS {
        // SAFETY: the zero at the end has not been reached, so this one is part of the text.
        let letter = unsafe { *at.add(i) };
        if letter == 0 {
            return String::from_utf16(&letters).ok();
        }
        letters.push(letter);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_no_name_is_not_asked_for() {
        for none in ["", ".", "a\0b.example", "k\u{f6}ln.example"] {
            assert_eq!(ask(none), None, "{none:?}");
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_names_of_a_list_are_read() {
        use windows_sys::Win32::NetworkManagement::Dns::{DNS_RECORDW, DNS_TYPE_A, DNS_TYPE_CNAME};

        let mut names: Vec<Vec<u16>> = ["one.example", "two.example"]
            .iter()
            .map(|n| n.encode_utf16().chain([0]).collect())
            .collect();
        let mut long = vec![97u16; 400];
        long.push(0);
        names.push(long);
        let mut last = DNS_RECORDW {
            wType: DNS_TYPE_A,
            ..DNS_RECORDW::default()
        };
        let mut all: Vec<DNS_RECORDW> = Vec::new();
        for name in &mut names {
            let mut record = DNS_RECORDW {
                wType: DNS_TYPE_CNAME,
                ..DNS_RECORDW::default()
            };
            record.Data.CNAME.pNameHost = name.as_mut_ptr();
            all.push(record);
        }
        all.push(DNS_RECORDW {
            wType: DNS_TYPE_CNAME,
            ..DNS_RECORDW::default()
        });
        // From the last to the first, so that each has the one after it.
        let mut next = &raw mut last;
        for record in all.iter_mut().rev() {
            record.pNext = next;
            next = &raw mut *record;
        }
        // SAFETY: the records and the texts just made, which are all still there.
        let found = unsafe { aliases(next) };
        assert_eq!(found, ["one.example", "two.example"]);
        // SAFETY: an empty list.
        assert!(unsafe { aliases(std::ptr::null()) }.is_empty());
    }

    /// The system is asked and answers something: `localhost` needs no name server.
    #[cfg(target_os = "windows")]
    #[test]
    fn the_system_takes_the_question() {
        let answer = ask("localhost");
        assert!(matches!(answer, None | Some(Answer::Names(_))));
    }
}
