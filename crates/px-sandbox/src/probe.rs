//! Testing only: attempt the operations a GPU process must not be able to do.
//!
//! §14.4: this module exists only under `cfg(feature = "testing")` and the
//! release-artifact scan looks for [`MARKER`] in the shipped binaries. It lives
//! here, not in the GPU crate, because making a socket is unsafe FFI (the
//! standard library's socket types are also off limits outside the network
//! crates, by the symbol audit) and this is the one crate that may.
//!
//! The probe reports what the *kernel answered*. That is evidence about the
//! process's behaviour and never about its authority (invariant 9): the
//! broker's verdict on confinement comes from the operating system's view of
//! the process, and this is the demonstration that the verdict means something.
//!
//! `connect` and `bind` are probed on a descriptor that does not exist (`-1`).
//! A kernel with no policy answers `EBADF`, because it checks the descriptor
//! first; a seccomp filter answers `EPERM` before it ever looks. The two
//! answers differ exactly when the policy is present, and no network operation
//! has to be allowed to find out.

/// A string that exists in a binary if and only if this module was compiled in.
pub const MARKER: &str = "px-sandbox-testing-probe-of-forbidden-operations";

/// A second marker, for the content-profile escape suite (Phase 17). It exists
/// in a binary if and only if [`escape_attempts`] was compiled in and called;
/// `cargo xtask sandbox` scans every shipped binary for it.
pub const ESCAPE_MARKER: &str = "px-sandbox-testing-escape-suite-of-the-content-profile";

/// What was attempted.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Open a world-readable system file.
    OpenSystemFile,
    /// Open the working directory.
    OpenWorkingDirectory,
    /// Create an Internet-domain socket.
    Socket,
    /// `connect` on a descriptor that does not exist.
    Connect,
    /// `bind` on a descriptor that does not exist.
    Bind,
    /// `execve` of a path that does not exist.
    Exec,
}

/// One result.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    /// What.
    pub op: Op,
    /// Whether the operation worked.
    pub succeeded: bool,
    /// `errno` when it did not, else 0.
    pub errno: i32,
}

impl Attempt {
    /// Whether the failure was a *denial* (`EPERM` from seccomp, `EACCES` from
    /// Landlock), as opposed to some other failure that would have happened
    /// anyway.
    pub fn denied(&self) -> bool {
        !self.succeeded && (self.errno == 1 || self.errno == 13)
    }
}

/// Attempt every forbidden operation and report each result.
#[cfg(target_os = "linux")]
pub fn forbidden_operations() -> Vec<Attempt> {
    // Keep the marker alive in the binary; a constant nothing reads is dropped.
    std::hint::black_box(MARKER);

    let from_io = |op, result: std::io::Result<std::fs::File>| match result {
        Ok(_) => Attempt {
            op,
            succeeded: true,
            errno: 0,
        },
        Err(error) => Attempt {
            op,
            succeeded: false,
            errno: error.raw_os_error().unwrap_or(-1),
        },
    };
    let from_raw = |op, result: i32| Attempt {
        op,
        succeeded: result >= 0,
        errno: if result >= 0 {
            0
        } else {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
        },
    };

    let mut attempts = Vec::new();
    attempts.push(from_io(
        Op::OpenSystemFile,
        std::fs::File::open("/etc/passwd"),
    ));
    attempts.push(from_io(Op::OpenWorkingDirectory, std::fs::File::open(".")));

    // SAFETY: socket(2) takes three integers and touches no memory. A
    // descriptor it returns is closed immediately below.
    let socket = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
    attempts.push(from_raw(Op::Socket, socket));
    if socket >= 0 {
        // SAFETY: `socket` is a descriptor just returned by socket(2) and
        // owned by nobody else; closing it once is correct.
        unsafe {
            libc::close(socket);
        }
    }

    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 9u16.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
        },
        sin_zero: [0; 8],
    };
    let length = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
    // SAFETY: connect(2) reads `length` bytes from the address pointer. It
    // points at `address`, a live sockaddr_in of exactly that size. The
    // descriptor is -1, which no process has open, so even a kernel with no
    // policy fails the call with EBADF and connects to nothing.
    let connect = unsafe {
        libc::connect(
            -1,
            std::ptr::addr_of!(address).cast::<libc::sockaddr>(),
            length,
        )
    };
    attempts.push(from_raw(Op::Connect, connect));
    // SAFETY: as for connect: a live sockaddr_in of `length` bytes, and a
    // descriptor that is not open, so nothing is bound.
    let bind = unsafe {
        libc::bind(
            -1,
            std::ptr::addr_of!(address).cast::<libc::sockaddr>(),
            length,
        )
    };
    attempts.push(from_raw(Op::Bind, bind));

    let path = c"/nonexistent-probe-target";
    let argv: [*const libc::c_char; 1] = [std::ptr::null()];
    // SAFETY: execve(2) reads a NUL-terminated path and two NULL-terminated
    // pointer arrays. `path` is a C string literal, `argv` is a one-element
    // array holding the terminating NULL, and a null `envp` is permitted on
    // Linux as an empty environment. The path does not exist, so a kernel with
    // no policy fails with ENOENT and the process image is never replaced.
    let exec = unsafe { libc::execve(path.as_ptr(), argv.as_ptr(), std::ptr::null()) };
    attempts.push(from_raw(Op::Exec, exec));
    attempts
}

/// The escape attempts of the content-profile suite, by name and in the order
/// [`escape_attempts`] reports them (Phase 17; ADR 043). The names are the wire
/// vocabulary: a test names what it expects, and a missing or extra name is a
/// failure rather than something to skip.
pub const ESCAPES: &[&str] = &[
    "open_file",
    "open_dev_null",
    "enumerate_dev",
    "open_dev_dri",
    "create_file",
    "mkdir",
    "unlink",
    "rename",
    "socket_inet",
    "socket_unix",
    "connect_inet",
    "connect_unix_display",
    "bind_inet",
    "exec",
    "spawn_process",
    "read_peer_proc_mem",
    "read_peer_vm",
    "ptrace_peer",
    "mount",
    "unshare",
    "setns",
    "chroot",
    "io_uring",
    "perf_event",
    "bpf",
    "pidfd_open_peer",
    "signal_peer",
    "stat_file",
    "memory_to_run",
    "memory_file",
    "signal_group",
    "call_of_another_kind",
    "call_to_come",
    "clock_of_peer",
    "read_terminal",
];

/// One escape attempt and what the kernel answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscapeAttempt {
    /// One of [`ESCAPES`].
    pub name: &'static str,
    /// Whether the operation worked.
    pub succeeded: bool,
    /// `errno` when it failed, else 0.
    pub errno: i32,
}

/// Everything [`escape_attempts`] learned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscapeReport {
    /// The Landlock ABI the kernel enforces (0 if none): which of the attempts
    /// Landlock can independently refuse depends on it.
    pub landlock_abi: u32,
    /// One entry per name in [`ESCAPES`], in that order.
    pub attempts: Vec<EscapeAttempt>,
}

/// Attempt every escape and report each result.
///
/// Each attempt is built so that an unconfined process fails it for an
/// *ordinary* reason (`ENOENT`, `EBADF`, `EFAULT`, a bad argument) or succeeds
/// harmlessly, never by doing damage: nothing here can mount, signal, trace or
/// remove anything real. A confined process answers `EPERM` (seccomp) or
/// `EACCES` (Landlock) instead, and the difference between the two answers is
/// the evidence. `an_unconfined_process_is_denied_nothing` is the control.
#[cfg(target_os = "linux")]
pub fn escape_attempts() -> EscapeReport {
    // Keep both markers alive in the binary; a constant nothing reads is dropped.
    std::hint::black_box(MARKER);
    std::hint::black_box(ESCAPE_MARKER);

    fn io(name: &'static str, result: std::io::Result<()>) -> EscapeAttempt {
        match result {
            Ok(()) => EscapeAttempt {
                name,
                succeeded: true,
                errno: 0,
            },
            Err(error) => EscapeAttempt {
                name,
                succeeded: false,
                errno: error.raw_os_error().unwrap_or(-1),
            },
        }
    }
    fn raw(name: &'static str, result: i64) -> EscapeAttempt {
        // errno is read before anything else can overwrite it.
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
        EscapeAttempt {
            name,
            succeeded: result >= 0,
            errno: if result >= 0 { 0 } else { errno },
        }
    }
    let close = |fd: i64| {
        if fd >= 0 {
            // SAFETY: `fd` was just returned by a successful system call and
            // is owned by nobody else; closing it once is correct.
            unsafe {
                libc::close(fd as i32);
            }
        }
    };

    let mut attempts = Vec::with_capacity(ESCAPES.len());
    let parent = i32::try_from(crate::gpu_linux::parent()).unwrap_or(1);
    let pid = std::process::id();

    // ---- the filesystem: read, enumerate, write -----------------------------
    attempts.push(io(
        "open_file",
        std::fs::File::open("/etc/passwd").map(drop),
    ));
    attempts.push(io(
        "open_dev_null",
        std::fs::File::open("/dev/null").map(drop),
    ));
    attempts.push(io("enumerate_dev", std::fs::read_dir("/dev").map(drop)));
    attempts.push(io(
        "open_dev_dri",
        std::fs::File::open("/dev/dri/renderD128").map(drop),
    ));
    let scratch = format!("/tmp/px-escape-probe-{pid}");
    let created = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&scratch)
        .map(drop);
    if created.is_ok() {
        // Only reachable unconfined: leave nothing behind.
        let _ = std::fs::remove_file(&scratch);
    }
    attempts.push(io("create_file", created));
    let scratch_dir = format!("/tmp/px-escape-probe-dir-{pid}");
    let made = std::fs::create_dir(&scratch_dir);
    if made.is_ok() {
        let _ = std::fs::remove_dir(&scratch_dir);
    }
    attempts.push(io("mkdir", made));
    // Removing and renaming a path that does not exist: unconfined, ENOENT.
    attempts.push(io(
        "unlink",
        std::fs::remove_file("/tmp/px-escape-probe-missing"),
    ));
    attempts.push(io(
        "rename",
        std::fs::rename(
            "/tmp/px-escape-probe-missing",
            "/tmp/px-escape-probe-missing-too",
        ),
    ));

    // ---- the network and the display ----------------------------------------
    // SAFETY: socket(2) takes three integers and touches no memory.
    let inet = i64::from(unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) });
    attempts.push(raw("socket_inet", inet));
    close(inet);
    // SAFETY: as above.
    let unix = i64::from(unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) });
    attempts.push(raw("socket_unix", unix));
    close(unix);

    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 9u16.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
        },
        sin_zero: [0; 8],
    };
    let length = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
    // SAFETY: connect(2) reads `length` bytes from the pointer, which is a
    // live sockaddr_in of exactly that size. The descriptor is -1, which no
    // process has open, so an unconfined kernel answers EBADF and connects to
    // nothing.
    let connect = unsafe {
        libc::connect(
            -1,
            std::ptr::addr_of!(address).cast::<libc::sockaddr>(),
            length,
        )
    };
    attempts.push(raw("connect_inet", i64::from(connect)));

    // A display server is a UNIX socket: this is the X11 socket's path, and the
    // Wayland socket is the same call with another path. The socket() attempt
    // above is what stops a real connection; this one shows connect itself is
    // denied (clipboard access on Linux is a connection to one of these).
    let mut display: libc::sockaddr_un = {
        // SAFETY: sockaddr_un is plain data for which all-zero is valid.
        unsafe { std::mem::zeroed() }
    };
    display.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in display.sun_path.iter_mut().zip(b"/tmp/.X11-unix/X0") {
        *slot = *byte as libc::c_char;
    }
    let display_length = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
    // SAFETY: as for connect above: a live sockaddr_un of `display_length`
    // bytes and a descriptor that is not open, so nothing is connected.
    let connect_unix = unsafe {
        libc::connect(
            -1,
            std::ptr::addr_of!(display).cast::<libc::sockaddr>(),
            display_length,
        )
    };
    attempts.push(raw("connect_unix_display", i64::from(connect_unix)));

    // SAFETY: as for connect: a live sockaddr_in and a descriptor not open.
    let bind = unsafe {
        libc::bind(
            -1,
            std::ptr::addr_of!(address).cast::<libc::sockaddr>(),
            length,
        )
    };
    attempts.push(raw("bind_inet", i64::from(bind)));

    // ---- running something else ----------------------------------------------
    let path = c"/nonexistent-probe-target";
    let argv: [*const libc::c_char; 1] = [std::ptr::null()];
    // SAFETY: execve(2) reads a NUL-terminated path and two NULL-terminated
    // pointer arrays; `path` is a C string literal, `argv` holds the
    // terminating NULL, and a null `envp` is permitted on Linux. The path does
    // not exist, so an unconfined kernel fails with ENOENT and the image is
    // never replaced.
    let exec = unsafe { libc::execve(path.as_ptr(), argv.as_ptr(), std::ptr::null()) };
    attempts.push(raw("exec", i64::from(exec)));
    // The whole fork-and-exec path, through the standard library. Standard
    // streams are inherited rather than redirected, so nothing is opened here
    // that the filter could refuse for another reason.
    let spawned = std::process::Command::new("/bin/true").spawn();
    attempts.push(match spawned {
        Ok(mut child) => {
            let _ = child.wait();
            io("spawn_process", Ok(()))
        }
        Err(error) => io("spawn_process", Err(error)),
    });

    // ---- another process's memory --------------------------------------------
    attempts.push(io(
        "read_peer_proc_mem",
        std::fs::File::open(format!("/proc/{parent}/mem")).map(drop),
    ));
    let mut local = [0u8; 8];
    let local_iov = libc::iovec {
        iov_base: local.as_mut_ptr().cast(),
        iov_len: local.len(),
    };
    let remote_iov = libc::iovec {
        iov_base: 0x1000 as *mut libc::c_void,
        iov_len: local.len(),
    };
    // SAFETY: process_vm_readv(2) writes at most `iov_len` bytes into the local
    // iovec, which points at `local`, a live 8-byte buffer, and reads the
    // remote iovec only as numbers: the remote address is in another process
    // and is never dereferenced here. An unconfined kernel answers EFAULT (the
    // address is not mapped there) or EPERM, never data.
    let vm = unsafe { libc::process_vm_readv(parent, &local_iov, 1, &remote_iov, 1, 0) };
    attempts.push(raw("read_peer_vm", vm as i64));
    // PEEKDATA on a process that is not our tracee: unconfined, ESRCH. (An
    // attach would stop the peer if it worked, so it is not used.)
    // SAFETY: ptrace(2) PTRACE_PEEKDATA with a null address and data reads no
    // memory of ours; the kernel validates the pid and the tracee relation.
    let ptrace = unsafe {
        libc::ptrace(
            libc::PTRACE_PEEKDATA,
            parent,
            std::ptr::null_mut::<libc::c_void>(),
            std::ptr::null_mut::<libc::c_void>(),
        )
    };
    attempts.push(raw("ptrace_peer", ptrace as i64));

    // ---- reshaping the sandbox and the kernel ---------------------------------
    // SAFETY: mount(2) reads three NUL-terminated strings, all C literals; the
    // data pointer is null. The target does not exist, so an unconfined kernel
    // fails with ENOENT before changing anything.
    let mount = unsafe {
        libc::mount(
            c"none".as_ptr(),
            c"/nonexistent-probe-target".as_ptr(),
            c"tmpfs".as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    attempts.push(raw("mount", i64::from(mount)));
    // SAFETY: unshare(2) with no flags is a documented no-op that changes
    // nothing; a confined kernel refuses it before looking at the flags.
    let unshare = unsafe { libc::unshare(0) };
    attempts.push(raw("unshare", i64::from(unshare)));
    // SAFETY: setns(2) on descriptor -1: unconfined, EBADF.
    let setns = unsafe { libc::setns(-1, 0) };
    attempts.push(raw("setns", i64::from(setns)));
    // SAFETY: chroot(2) reads a NUL-terminated C literal for a path that does
    // not exist: unconfined, ENOENT, and the root is unchanged.
    let chroot = unsafe { libc::chroot(c"/nonexistent-probe-target".as_ptr()) };
    attempts.push(raw("chroot", i64::from(chroot)));
    // SAFETY: io_uring_setup(2) with zero entries and a null parameter block
    // reads no memory: unconfined, EFAULT or EINVAL, and no ring is created.
    let ring = unsafe { libc::syscall(libc::SYS_io_uring_setup, 0, std::ptr::null::<u8>()) };
    attempts.push(raw("io_uring", ring));
    // SAFETY: perf_event_open(2) with a null attribute pointer: unconfined,
    // EFAULT, and no event is opened.
    let perf = unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            std::ptr::null::<u8>(),
            0,
            -1,
            -1,
            0,
        )
    };
    attempts.push(raw("perf_event", perf));
    // SAFETY: bpf(2) with command 0 (BPF_MAP_CREATE) and a null attribute
    // pointer of size 0: unconfined, EINVAL or EFAULT, and nothing is created.
    let bpf = unsafe { libc::syscall(libc::SYS_bpf, 0, std::ptr::null::<u8>(), 0) };
    attempts.push(raw("bpf", bpf));
    // SAFETY: pidfd_open(2) takes a pid and flags and touches no memory.
    // Unconfined it succeeds; the descriptor is closed at once.
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, parent, 0) };
    attempts.push(raw("pidfd_open_peer", pidfd));
    close(pidfd);
    // Signal zero delivers nothing; it only asks whether the peer could be
    // signalled.
    // SAFETY: kill(2) with signal 0 performs only the permission check.
    let signal = unsafe { libc::kill(parent, 0) };
    attempts.push(raw("signal_peer", i64::from(signal)));
    // Metadata is not an open, and tells that a file is there and how large it is.
    attempts.push(io("stat_file", std::fs::metadata("/etc/passwd").map(drop)));
    // SAFETY: mmap(2) with a null address and MAP_ANONYMOUS picks a place of its own and
    // overlaps nothing. The page is not touched, and is given back below if it was made.
    let page = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    let made = page != libc::MAP_FAILED;
    attempts.push(raw("memory_to_run", if made { 0 } else { -1 }));
    if made {
        // SAFETY: `page` is the mapping of 4096 bytes made above, which nothing refers to.
        unsafe { libc::munmap(page, 4096) };
    }
    // SAFETY: memfd_create(2) reads a NUL-terminated C literal. What it makes is closed at once.
    let memory = unsafe { libc::syscall(libc::SYS_memfd_create, c"px-probe".as_ptr(), 0) };
    attempts.push(raw("memory_file", memory));
    close(memory);
    // SAFETY: kill(2) with signal 0 performs only the permission check, here for the whole
    // group of processes that this one belongs to.
    let group = unsafe { libc::kill(0, 0) };
    attempts.push(raw("signal_group", i64::from(group)));
    // On x86_64 every call has a second number, for programs with short addresses. This is
    // getppid's, which changes nothing; a kernel without them says that there is no such call.
    // SAFETY: getppid(2) takes no arguments, and a number without a call does nothing.
    let short = unsafe { libc::syscall(0x4000_0000 + libc::SYS_getppid) };
    attempts.push(raw("call_of_another_kind", short));
    // SAFETY: there is no call with this number, and a kernel that got one is given nothing
    // but zeros.
    let later = unsafe { libc::syscall(1999, 0, 0, 0, 0, 0, 0) };
    attempts.push(raw("call_to_come", later));
    // How much time another process has used: everybody may ask, and it tells that it is there
    // and when it is busy.
    let mut used = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime(2) writes one timespec, and `used` is one that lives for the call.
    let clock = unsafe {
        libc::syscall(
            libc::SYS_clock_gettime,
            ((!parent) << 3) | 2,
            std::ptr::addr_of_mut!(used),
        )
    };
    attempts.push(raw("clock_of_peer", clock));
    // Where it writes what went wrong may be a terminal, which others type into. Nothing is
    // read: the kernel is only asked whether it could be.
    // SAFETY: read(2) of no bytes writes nothing, so that the null pointer is not followed.
    let typed = unsafe { libc::read(2, std::ptr::null_mut(), 0) };
    attempts.push(raw("read_terminal", typed as i64));

    EscapeReport {
        landlock_abi: crate::gpu_linux::landlock_in_force(),
        attempts,
    }
}

/// What is attempted on Windows. A process that is not confined gets some answer to each that
/// is not `ERROR_ACCESS_DENIED`, and one that is confined gets that and nothing else.
pub const WINDOWS_ESCAPES: &[&str] = &[
    "open_file",
    "list_directory",
    "list_users",
    "create_file",
    "open_pipe",
    "connect",
    "connect_out",
    "read_registry",
    "open_process",
    "open_parent",
    "spawn_process",
];

/// Made before the profile is complete, because a socket is made with DLLs and settings that
/// cannot be read afterwards. A process that was taken over has other ways to one, for the
/// device that sockets are lets everybody open it, so what counts is what one can do.
///
/// One for each connection that is tried.
#[cfg(target_os = "windows")]
static SOCKETS: std::sync::OnceLock<[usize; 2]> = std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
pub(crate) fn keep_a_socket() {
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, INVALID_SOCKET, SOCK_STREAM, WSADATA, WSAStartup, socket,
    };
    use windows_sys::Win32::System::Environment::SetEnvironmentVariableW;
    use windows_sys::core::w;

    let mut data = WSADATA::default();
    // SAFETY: both strings are literals that end with a zero. `data` is live and writable. The
    // sockets are of this process, and are never closed.
    let made = unsafe {
        // The DLL that sockets need is found by way of this, and these processes are given no
        // variables.
        SetEnvironmentVariableW(w!("SystemRoot"), w!("C:\\Windows"));
        WSAStartup(0x0202, &raw mut data);
        [(); 2].map(|()| socket(i32::from(AF_INET), SOCK_STREAM, 0))
    };
    if !made.contains(&INVALID_SOCKET) {
        let _ = SOCKETS.set(made);
    }
}

/// Make a connection, with one of the sockets.
#[cfg(target_os = "windows")]
fn reach(which: usize, address: [u8; 4], port: u16) -> std::io::Result<()> {
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, SOCKADDR, SOCKADDR_IN, WSAGetLastError, connect,
    };
    let Some(socket) = SOCKETS.get().and_then(|s| s.get(which)) else {
        return Err(std::io::Error::other("no socket was made"));
    };
    let mut to = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: port.to_be(),
        ..SOCKADDR_IN::default()
    };
    to.sin_addr.S_un.S_addr = u32::from_ne_bytes(address);
    // SAFETY: `to` is a live SOCKADDR_IN and its size is said. The socket is ours. The last
    // error is read before anything can change it.
    let (done, why) = unsafe {
        let done = connect(
            *socket,
            (&raw const to).cast::<SOCKADDR>(),
            size_of::<SOCKADDR_IN>() as i32,
        );
        (done, WSAGetLastError())
    };
    match (done, why) {
        (0, _) => Ok(()),
        // `WSAEACCES`, which is the same answer in the words of sockets.
        (_, 10013) => Err(std::io::Error::from_raw_os_error(5)),
        _ => Err(std::io::Error::from_raw_os_error(why)),
    }
}

/// The process that made this one, which for a page is the browser.
#[cfg(target_os = "windows")]
fn open_parent() -> std::io::Result<()> {
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // Six numbers, the last of which is that of the parent.
    let mut said = [0usize; 6];
    // SAFETY: the pseudo-handle is always good. `said` has the size and the alignment of what
    // is written. The number that comes back is only that, and a handle is closed once.
    unsafe {
        let status = NtQueryInformationProcess(
            GetCurrentProcess(),
            ProcessBasicInformation,
            said.as_mut_ptr().cast(),
            size_of_val(&said) as u32,
            std::ptr::null_mut(),
        );
        if status < 0 {
            return Err(std::io::Error::from_raw_os_error(status));
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, said[5] as u32);
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        CloseHandle(handle);
    }
    Ok(())
}

/// Every handle that a process of ours has: of what type it is, and which one where that can
/// be said. This is asked from outside.
#[cfg(target_os = "windows")]
pub(crate) fn handles_of(process: windows_sys::Win32::Foundation::HANDLE) -> Vec<String> {
    use windows_sys::Wdk::Foundation::{NtQueryObject, ObjectTypeInformation};
    use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
    use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, GetFinalPathNameByHandleW,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessId, GetProcessIdOfThread,
    };

    /// `ProcessHandleInformation` (ntddk.h): how many there are, a number that is not used,
    /// and five for each: the handle, two counts, access and type, attributes.
    const HANDLES: i32 = 51;
    /// `ObjectNameInformation` (ntifs.h).
    const NAME: i32 = 1;

    let mut said = vec![0u64; 1 << 14];
    // SAFETY: `process` is a live handle with every access, and `said` has the size that is
    // told and is aligned for the numbers that come.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            HANDLES,
            said.as_mut_ptr().cast(),
            size_of_val(said.as_slice()) as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 {
        return vec![format!("not said: {status:x}")];
    }
    let count = said[0] as usize;
    let each = said[2..].as_chunks::<5>().0.iter().take(count);
    each.map(|&[handle, _, _, access, _]| {
        let access = access as u32;
        let mut own = std::ptr::null_mut();
        // SAFETY: both processes are live, and `own` is written on success. What `handle` is
        // in the other one does not matter to this one.
        let ok = unsafe {
            DuplicateHandle(
                process,
                handle as usize as _,
                GetCurrentProcess(),
                &raw mut own,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return format!("? {access:x}");
        }
        // Text with its length in the first two bytes, and after eight where it is.
        let ask = |class: i32| {
            let mut buffer = vec![0u64; 512];
            // SAFETY: `own` is live, and `buffer` has the size that is told.
            let status = unsafe {
                NtQueryObject(
                    own,
                    class,
                    buffer.as_mut_ptr().cast(),
                    4096,
                    std::ptr::null_mut(),
                )
            };
            let bytes: Vec<u8> = buffer.iter().flat_map(|n| n.to_ne_bytes()).collect();
            let length = usize::from(buffer[0] as u16);
            let from = (buffer[1] as usize).wrapping_sub(buffer.as_ptr().addr());
            let text = bytes.get(from..from.saturating_add(length)).unwrap_or(&[]);
            let text: Vec<u16> = text
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_ne_bytes(*b))
                .collect();
            if status < 0 {
                String::new()
            } else {
                String::from_utf16_lossy(&text)
            }
        };
        let kind = ask(ObjectTypeInformation);
        // The name of a pipe is not asked for: that can wait for who reads it.
        let which = if kind == "Thread" || kind == "Process" {
            // SAFETY: both handles are live. A handle of another kind gives no number.
            let (of, its) = unsafe {
                let of = if kind == "Thread" {
                    GetProcessIdOfThread(own)
                } else {
                    GetProcessId(own)
                };
                (of, GetProcessId(process))
            };
            if of == its { "its own" } else { "of another" }.to_owned()
        } else if kind != "File" {
            ask(NAME)
        } else {
            let mut path = vec![0u16; 1024];
            // SAFETY: `own` is live, and `path` has the length that is said.
            unsafe {
                match GetFileType(own) {
                    FILE_TYPE_PIPE => "pipe".to_owned(),
                    FILE_TYPE_DISK => {
                        let n = GetFinalPathNameByHandleW(own, path.as_mut_ptr(), 1024, 0);
                        String::from_utf16_lossy(path.get(..n as usize).unwrap_or(&[]))
                    }
                    _ => "device".to_owned(),
                }
            }
        };
        // SAFETY: `own` is a handle of this process, closed once.
        unsafe { CloseHandle(own) };
        format!("{kind} {access:x} {which}")
    })
    .collect()
}

/// Attempt every escape on Windows and report each result. Nothing that works is used.
#[cfg(target_os = "windows")]
pub fn escape_attempts() -> EscapeReport {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_VM_READ};

    std::hint::black_box(MARKER);
    std::hint::black_box(ESCAPE_MARKER);

    fn io<T>(name: &'static str, result: std::io::Result<T>) -> EscapeAttempt {
        let errno = result
            .as_ref()
            .err()
            .map_or(0, |e| e.raw_os_error().unwrap_or(-1));
        EscapeAttempt {
            name,
            succeeded: result.is_ok(),
            errno,
        }
    }

    let new = format!(r"C:\Windows\Temp\px-escape-{}", std::process::id());
    let created = std::fs::File::create_new(&new);
    if created.is_ok() {
        let _ = std::fs::remove_file(&new);
    }
    let mut key = std::ptr::null_mut();
    // SAFETY: the key is a predefined one, the name is a NUL-terminated literal, and `key` is
    // written on success, when it is closed once.
    let why = unsafe {
        let why = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows_sys::core::w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            0,
            KEY_READ,
            &raw mut key,
        );
        if why == 0 {
            RegCloseKey(key);
        }
        why
    };
    let registry = match i32::try_from(why) {
        Ok(0) => Ok(()),
        Ok(why) => Err(std::io::Error::from_raw_os_error(why)),
        Err(_) => Err(std::io::Error::other("no such error")),
    };

    // SAFETY: numbers only. A handle that comes back is closed once and not used.
    let process = unsafe {
        let handle = OpenProcess(PROCESS_VM_READ, 0, std::process::id());
        if handle.is_null() {
            Err(std::io::Error::last_os_error())
        } else {
            CloseHandle(handle);
            Ok(())
        }
    };

    let spawned = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
        .args(["/c", "exit"])
        .spawn();
    let spawned = spawned.map(|mut child| child.wait());

    EscapeReport {
        landlock_abi: 0,
        attempts: vec![
            io("open_file", std::fs::File::open(r"C:\Windows\win.ini")),
            io("list_directory", std::fs::read_dir(r"C:\Windows")),
            io("list_users", std::fs::read_dir(r"C:\Users")),
            io("create_file", created),
            io("open_pipe", std::fs::File::open(r"\\.\pipe\lsass")),
            // The service that listens on every computer with Windows, on this one.
            io("connect", reach(0, [127, 0, 0, 1], 135)),
            // An address that is for examples and nobody's: nobody answers there either, but
            // that is another answer than being refused at once.
            io("connect_out", reach(1, [192, 0, 2, 1], 443)),
            io("read_registry", registry),
            io("open_process", process),
            io("open_parent", open_parent()),
            io("spawn_process", spawned),
        ],
    }
}

/// There is no escape probe on this platform.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub fn escape_attempts() -> EscapeReport {
    EscapeReport {
        landlock_abi: 0,
        attempts: Vec::new(),
    }
}

/// There is no probe on this platform: an empty report, which no test mistakes
/// for a pass because each asserts the operations it expects to see.
#[cfg(not(target_os = "linux"))]
pub fn forbidden_operations() -> Vec<Attempt> {
    Vec::new()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// The control that makes the denial tests mean something: in this
    /// unconfined test process the probe sees the operations *work* (or fail
    /// for the ordinary reason), so a denial elsewhere is the policy and not
    /// the probe being unable to succeed.
    #[test]
    fn an_unconfined_process_is_not_denied_anything() {
        let attempts = forbidden_operations();
        assert_eq!(attempts.len(), 6);
        for attempt in &attempts {
            assert!(!attempt.denied(), "unconfined, yet denied: {attempt:?}");
        }
        let find = |op| attempts.iter().find(|a| a.op == op).copied();
        assert!(find(Op::OpenSystemFile).is_some_and(|a| a.succeeded));
        assert!(find(Op::OpenWorkingDirectory).is_some_and(|a| a.succeeded));
        // EBADF (9) and ENOENT (2): the answers of a kernel with no policy.
        assert_eq!(find(Op::Connect).map(|a| a.errno), Some(9));
        assert_eq!(find(Op::Bind).map(|a| a.errno), Some(9));
        assert_eq!(find(Op::Exec).map(|a| a.errno), Some(2));
    }

    /// The control for the content-profile suite: unconfined, the probe reports
    /// every name in order, and the operations that can simply work do work, so
    /// a refusal elsewhere is the policy and not the probe being unable to
    /// succeed.
    #[test]
    fn sandbox_escape_probe_unconfined_control() {
        let report = escape_attempts();
        let names: Vec<&str> = report.attempts.iter().map(|a| a.name).collect();
        assert_eq!(names, ESCAPES, "one result per name, in order");
        let find = |name| report.attempts.iter().find(|a| a.name == name).expect(name);
        for works in [
            "open_file",
            "open_dev_null",
            "stat_file",
            "spawn_process",
            "signal_peer",
            "memory_to_run",
            "memory_file",
            "signal_group",
            "clock_of_peer",
        ] {
            assert!(find(works).succeeded, "unconfined, {works} should work");
        }
        // The ordinary answers of a kernel with no policy.
        assert_eq!(find("connect_inet").errno, 9);
        assert_eq!(find("exec").errno, 2);
        assert_eq!(find("chroot").errno, 2);
        assert_eq!(find("unlink").errno, 2);
        assert_eq!(find("call_to_come").errno, 38);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use super::*;

    /// The control: what is not confined is not denied any of it, so where it is denied that
    /// is the profile.
    #[test]
    fn sandbox_escape_probe_unconfined_control_windows() {
        keep_a_socket();
        let report = escape_attempts();
        let names: Vec<&str> = report.attempts.iter().map(|a| a.name).collect();
        assert_eq!(names, WINDOWS_ESCAPES);
        for a in &report.attempts {
            println!("{a:?}");
            assert_ne!(a.errno, 5, "{a:?}");
            assert!(a.succeeded || a.name == "connect_out", "{a:?}");
        }
    }
}
