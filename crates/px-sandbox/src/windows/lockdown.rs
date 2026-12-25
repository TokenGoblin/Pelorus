//! Two tokens: one to start with, and one that opens nothing (ADR 122).
//!
//! Low integrity keeps a process from writing, and no more: it could read every file of its
//! user and speak to the network. What takes that away is a token that is checked twice.
//! Windows gives a token with *restricting* SIDs only what both its user and one of those
//! SIDs are given, and here that SID is `S-1-0-0`, which stands for nobody. No list of
//! who may have a file, a registry key or another process names nobody.
//!
//! The device that sockets are is the exception: it lets everybody open it. So both tokens are
//! in an AppContainer besides, one for each process, that may do nothing at all, and the
//! firewall of Windows lets no such container speak to a network or to this computer. Windows
//! needs one to be registered only to start an app from a profile, not for a token to be in it.
//!
//! A program cannot be started with such a token, for its own DLLs are files. So the process
//! is made with it, and its first thread wears another one until it has what it needs: the
//! user's own rights without their privileges, at low integrity, as before this. The process
//! takes that off itself ([`enter`]), before it reads a byte that a page had a part in, and
//! cannot put it on again. The parent asks Windows whether it is off ([`verify`]).
//!
//! A container may not read the folder that the browser is in. So these programs bring along
//! the parts of the C runtime they use (`.cargo/config.toml`), and all the other DLLs that they
//! need are those of Windows, which every container may read.

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{ERROR_NO_TOKEN, GetLastError, HANDLE};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx, EqualSid, GetTokenInformation,
    RevertToSelf, SID, SID_AND_ATTRIBUTES, SID_IDENTIFIER_AUTHORITY, SecurityImpersonation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ALL_ACCESS, TOKEN_GROUPS, TOKEN_IMPERSONATE, TOKEN_QUERY,
    TOKEN_USER, TokenCapabilities, TokenGroups, TokenImpersonation, TokenIsAppContainer,
    TokenRestrictedSids, TokenUser,
};
use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, ResumeThread,
    SetThreadToken,
};

use super::{LOW_INTEGRITY_RID, OwnedHandle, SE_GROUP_INTEGRITY, failed, lower_integrity_to};
use crate::{PolicyError, Rung};

/// `SECURITY_MANDATORY_UNTRUSTED_RID` (winnt.h): below everything.
pub(super) const UNTRUSTED_RID: u32 = 0;

fn no(detail: &'static str) -> PolicyError {
    failed(Rung::Lockdown, detail)
}

/// `S-1-0-0`.
fn nobody() -> SID {
    SID {
        Revision: 1,
        SubAuthorityCount: 1,
        IdentifierAuthority: SID_IDENTIFIER_AUTHORITY { Value: [0; 6] },
        SubAuthority: [0],
    }
}

/// What a token says of `class`, however long that is.
fn information(token: &OwnedHandle, class: i32) -> Result<Vec<u64>, PolicyError> {
    let mut size = 0u32;
    // SAFETY: `token` is live and has TOKEN_QUERY. A null buffer of no length asks for the
    // size, which is written to `size`; the call fails and that is not looked at.
    unsafe {
        GetTokenInformation(token.raw(), class, std::ptr::null_mut(), 0, &raw mut size);
    }
    // Eight bytes at a time, for there are pointers in it, and some to spare.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8) + 4];
    // SAFETY: as above, with a buffer that has at least `size` writable bytes and is aligned
    // for whatever the class has in it.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            class,
            buffer.as_mut_ptr().cast::<c_void>(),
            size,
            &raw mut size,
        )
    };
    (ok != 0)
        .then_some(buffer)
        .ok_or_else(|| no("a token could not be read"))
}

/// The SIDs in what a token says of its groups. They point into `said`.
fn sids(said: &[u64]) -> Vec<SID_AND_ATTRIBUTES> {
    let groups = said.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: `said` is what the call above gave for a class whose structure is TOKEN_GROUPS:
    // a count, and that many entries from `Groups` on, all of them inside of it.
    let all = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>(),
            (*groups).GroupCount as usize,
        )
    };
    all.to_vec()
}

/// A token made of `token` without its privileges, with `disabled` only counting against it
/// and `restricting` asked as well.
fn made_of(
    token: &OwnedHandle,
    disabled: &[SID_AND_ATTRIBUTES],
    restricting: &[SID_AND_ATTRIBUTES],
) -> Result<OwnedHandle, PolicyError> {
    let count = |all: &[SID_AND_ATTRIBUTES]| {
        u32::try_from(all.len()).map_err(|_| no("a token has too many groups"))
    };
    let mut made: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is live and has TOKEN_DUPLICATE. Both lists are live with the lengths
    // that are said, and so are the SIDs that they point to, which the callers hold. `made`
    // is written on success and checked before use.
    let ok = unsafe {
        CreateRestrictedToken(
            token.raw(),
            DISABLE_MAX_PRIVILEGE,
            count(disabled)?,
            disabled.as_ptr(),
            0,
            std::ptr::null(),
            count(restricting)?,
            restricting.as_ptr(),
            &raw mut made,
        )
    };
    (ok != 0)
        .then(|| OwnedHandle::from_nullable(made))
        .flatten()
        .ok_or_else(|| no("a token that opens nothing could not be made"))
}

/// What `ntdll` is told of an object that has no name.
#[repr(C)]
struct Unnamed {
    length: u32,
    root: HANDLE,
    name: *const c_void,
    attributes: u32,
    security: *const c_void,
    quality: *const c_void,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// Of the class 0 it says, in six numbers, a few things about a process. The second is
    /// where its environment block is, the PEB.
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: i32,
        said: *mut c_void,
        size: u32,
        written: *mut u32,
    ) -> i32;

    /// A token in a container of its own, as `CreateProcess` makes one for an app. There is
    /// no other way to have one for a thread.
    fn NtCreateLowBoxToken(
        token: *mut HANDLE,
        existing: HANDLE,
        access: u32,
        attributes: *const Unnamed,
        package: *const c_void,
        capability_count: u32,
        capabilities: *const SID_AND_ATTRIBUTES,
        handle_count: u32,
        handles: *const HANDLE,
    ) -> i32;
}

/// The SID of a container: `S-1-15-2` and seven numbers.
#[repr(C)]
struct Package {
    revision: u8,
    count: u8,
    authority: [u8; 6],
    parts: [u32; 8],
}

impl Package {
    /// One that nothing else on the computer has.
    fn new() -> Result<Package, PolicyError> {
        let mut parts = [0u32; 8];
        let random = random::<28>()?;
        for (part, four) in parts.iter_mut().skip(1).zip(random.as_chunks::<4>().0) {
            *part = u32::from_ne_bytes(*four);
        }
        parts[0] = 2;
        Ok(Package {
            revision: 1,
            count: 8,
            authority: [0, 0, 0, 0, 0, 15],
            parts,
        })
    }
}

/// `token` in the container `package`, which has no capability. Without the one for it, the
/// firewall of Windows lets nothing in a container speak to a network or to this computer.
fn boxed(token: &OwnedHandle, package: &Package) -> Result<OwnedHandle, PolicyError> {
    let unnamed = Unnamed {
        length: super::size_u32::<Unnamed>()?,
        root: std::ptr::null_mut(),
        name: std::ptr::null(),
        attributes: 0,
        security: std::ptr::null(),
        quality: std::ptr::null(),
    };
    let mut made: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is live and has every access of its maker. `unnamed` says its own size
    // and has no pointers, and `package` is a well-formed SID of eight parts; both outlive the
    // call. There are no capabilities and no handles. `made` is written on success and checked
    // before use.
    let status = unsafe {
        NtCreateLowBoxToken(
            &raw mut made,
            token.raw(),
            TOKEN_ALL_ACCESS,
            &raw const unnamed,
            (&raw const *package).cast::<c_void>(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        )
    };
    (status >= 0)
        .then(|| OwnedHandle::from_nullable(made))
        .flatten()
        .ok_or_else(|| no("a container could not be made for the process"))
}

/// Random numbers of the system.
fn random<const N: usize>() -> Result<[u8; N], PolicyError> {
    let mut bytes = [0u8; N];
    let len = u32::try_from(N).map_err(|_| no("too many random numbers"))?;
    // SAFETY: `bytes` has as many writable bytes as is said. No provider is named, which the
    // flag asks for.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    (status == 0)
        .then_some(bytes)
        .ok_or_else(|| no("there are no random numbers"))
}

/// What a process is made with.
pub(super) struct Tokens {
    /// That of the process: it opens nothing.
    pub(super) process: OwnedHandle,
    /// That of its first thread, to start with.
    first: OwnedHandle,
}

/// Both, made of this process's own.
pub(super) fn tokens(own: &OwnedHandle) -> Result<Tokens, PolicyError> {
    let user = information(own, TokenUser)?;
    let groups = information(own, TokenGroups)?;
    // SAFETY: what the call gave for TokenUser begins with a TOKEN_USER, whose SID is in
    // `user` too.
    let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User };
    let everyone: Vec<SID_AND_ATTRIBUTES> = std::iter::once(user_sid)
        .chain(sids(&groups))
        .filter(|s| s.Attributes & SE_GROUP_INTEGRITY == 0)
        // The attributes say what the group is in the token it comes from. In a list of
        // these they have to be zero.
        .map(|s| SID_AND_ATTRIBUTES {
            Sid: s.Sid,
            Attributes: 0,
        })
        .collect();

    let mut nobody = nobody();
    let only = [SID_AND_ATTRIBUTES {
        Sid: (&raw mut nobody).cast::<c_void>(),
        Attributes: 0,
    }];
    // Each process has a container of its own, so what one of them has is nothing to another.
    let package = Package::new()?;
    let process = made_of(own, &everyone, &only)?;
    lower_integrity_to(&process, LOW_INTEGRITY_RID)?;
    let process = boxed(&process, &package)?;

    // A process whose token is restricted may only wear one that is too, or Windows lets it
    // look at that and no more. This one is restricted to all that the user is.
    let same = made_of(own, &[], &everyone)?;
    lower_integrity_to(&same, LOW_INTEGRITY_RID)?;
    let same = boxed(&same, &package)?;
    let mut first: HANDLE = std::ptr::null_mut();
    // SAFETY: `same` is a live token with every access of its maker. No attributes are given,
    // and `first` is written on success and checked before use.
    let ok = unsafe {
        DuplicateTokenEx(
            same.raw(),
            TOKEN_IMPERSONATE | TOKEN_QUERY,
            std::ptr::null(),
            SecurityImpersonation,
            TokenImpersonation,
            &raw mut first,
        )
    };
    let first = (ok != 0)
        .then(|| OwnedHandle::from_nullable(first))
        .flatten()
        .ok_or_else(|| no("a token to start with could not be made"))?;
    Ok(Tokens { process, first })
}

/// Have the DLLs of a process that waits to be started be loaded by its first thread alone.
///
/// Windows has a few threads of its own do that at the same time, and those wear nothing: with
/// the token of the process they find no DLL, and now and then the process ended before it had
/// begun. How many there may be is in what a process is started with, and can be said for a
/// program only there or for the whole computer in the registry.
pub(super) fn load_alone(process: &OwnedHandle) -> Result<(), PolicyError> {
    /// `PEB.ProcessParameters`, `RTL_USER_PROCESS_PARAMETERS.Length` and `.LoaderThreads`, where
    /// they are in a process of 64 bits. They have been there since there are such threads.
    const PARAMETERS: usize = 0x20;
    const LENGTH: usize = 0x4;
    const THREADS: usize = 0x40C;

    let unknown = || no("where the process says how it is loaded is not known");
    if size_of::<usize>() != 8 {
        return Err(unknown());
    }
    let mut said = [0usize; 6];
    // SAFETY: `process` is a live handle with every access. `said` has the size that is told
    // and the alignment of what is written.
    let status = unsafe {
        NtQueryInformationProcess(
            process.raw(),
            0,
            said.as_mut_ptr().cast::<c_void>(),
            super::size_u32::<[usize; 6]>()?,
            std::ptr::null_mut(),
        )
    };
    if status < 0 || said[1] == 0 {
        return Err(unknown());
    }
    let parameters = usize::from_ne_bytes(peek(process, said[1] + PARAMETERS)?);
    let length = u32::from_ne_bytes(peek(process, parameters + LENGTH)?);
    if parameters == 0 || (length as usize) < THREADS + 4 {
        return Err(unknown());
    }
    let one = 1u32;
    let mut written = 0usize;
    // SAFETY: `process` is live and waits, so nothing reads this meanwhile. The place is in
    // what it was started with, which is as long as was asked above. `one` has the four bytes
    // that are said, and `written` is live.
    let ok = unsafe {
        WriteProcessMemory(
            process.raw(),
            std::ptr::without_provenance(parameters + THREADS),
            (&raw const one).cast::<c_void>(),
            4,
            &raw mut written,
        )
    };
    (ok != 0 && written == 4)
        .then_some(())
        .ok_or_else(|| no("the process could not be told how to load"))
}

/// Some bytes of the memory of a process of ours.
fn peek<const N: usize>(process: &OwnedHandle, at: usize) -> Result<[u8; N], PolicyError> {
    let mut bytes = [0u8; N];
    let mut read = 0usize;
    // SAFETY: `process` is a live handle with every access. An address that is none of its
    // makes the call fail. `bytes` has the length that is said, and `read` is live.
    let ok = unsafe {
        ReadProcessMemory(
            process.raw(),
            std::ptr::without_provenance(at),
            bytes.as_mut_ptr().cast::<c_void>(),
            N,
            &raw mut read,
        )
    };
    (ok != 0 && read == N)
        .then_some(bytes)
        .ok_or_else(|| no("the memory of the process could not be read"))
}

/// Have a thread that waits to be started wear the token to start with, and start it.
pub(super) fn begin(thread: &OwnedHandle, tokens: &Tokens) -> Result<(), PolicyError> {
    let handle = thread.raw();
    // SAFETY: `handle` is the live handle of a thread of ours, with every access, and the
    // token is a live one for impersonation. Both are only read.
    if unsafe { SetThreadToken(&raw const handle, tokens.first.raw()) } == 0 {
        return Err(no("the process could not be given a token to start with"));
    }
    // SAFETY: as above. The thread was made to wait and nobody else starts it.
    if unsafe { ResumeThread(handle) } == u32::MAX {
        return Err(no("the process could not be started"));
    }
    Ok(())
}

/// Ask Windows whether the token of this process is the one that opens nothing, in a
/// container that may do nothing.
pub(super) fn verify_made(token: &OwnedHandle) -> Result<(), PolicyError> {
    let said = information(token, TokenRestrictedSids)?;
    let mut nobody = nobody();
    let all = sids(&said);
    let [one] = all.as_slice() else {
        return Err(no("the token of the process is not restricted to nobody"));
    };
    // SAFETY: `one` points to a SID in `said`, and the other one is a well-formed SID of ours.
    if unsafe { EqualSid(one.Sid, (&raw mut nobody).cast::<c_void>()) } == 0 {
        return Err(no("the token of the process is restricted to somebody"));
    }
    let contained = information(token, TokenIsAppContainer)?;
    // The answer is a number of four bytes, which are the first of `contained`.
    if contained
        .first()
        .is_none_or(|n| n.to_ne_bytes()[..4] == [0; 4])
    {
        return Err(no("the process is in no container"));
    }
    if !sids(&information(token, TokenCapabilities)?).is_empty() {
        return Err(no("the container of the process may do something"));
    }
    Ok(())
}

/// Ask Windows whether the first thread of a process has taken off what it started with. A
/// thread that is made later never has it.
pub(super) fn verify_thread(thread: &OwnedHandle) -> Result<(), PolicyError> {
    match worn(thread.raw()) {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(no("the process still has the token it started with")),
        Err(error) => Err(error),
    }
}

/// The token that a thread wears over that of its process.
fn worn(thread: HANDLE) -> Result<Option<OwnedHandle>, PolicyError> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `thread` is a live handle, or the one that always means the calling thread. The
    // process's own rights are used to ask, not those of the token. `token` is written on
    // success. The last error is read before anything else can change it.
    let (ok, why) = unsafe {
        let ok = OpenThreadToken(thread, TOKEN_QUERY, 1, &raw mut token);
        (ok, GetLastError())
    };
    if ok != 0 {
        return Ok(OwnedHandle::from_nullable(token));
    }
    if why == ERROR_NO_TOKEN {
        return Ok(None);
    }
    Err(no(
        "whether a thread has a token of its own cannot be asked",
    ))
}

/// Take off what this process was started with. Afterwards it can open nothing, whatever it
/// is made to do.
///
/// What it needs from the system later is asked for once before: where random numbers come
/// from is a device, and its DLL stays loaded and open.
pub(crate) fn enter() -> Result<Vec<Rung>, PolicyError> {
    std::hint::black_box(random::<16>()?);
    #[cfg(feature = "testing")]
    crate::probe::keep_a_socket();
    // The standard library has a way of its own to them.
    std::hint::black_box(std::hash::RandomState::new());
    std::hint::black_box(std::time::SystemTime::now());

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo-handle of the calling process is always good. `token` is written on
    // success and checked before use.
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_DEFAULT | TOKEN_QUERY,
            &raw mut token,
        )
    };
    let own = (ok != 0)
        .then(|| OwnedHandle::from_nullable(token))
        .flatten()
        .ok_or_else(|| no("the process cannot open its own token"))?;
    lower_integrity_to(&own, UNTRUSTED_RID)?;
    drop(own);

    // SAFETY: no arguments and no memory; it ends what `begin` began.
    if unsafe { RevertToSelf() } == 0 {
        return Err(no("the token to start with could not be taken off"));
    }
    // SAFETY: the pseudo-handle of the calling thread is always good.
    if worn(unsafe { GetCurrentThread() })?.is_some() {
        return Err(no("the token to start with is still on"));
    }
    Ok(vec![Rung::Lockdown])
}
