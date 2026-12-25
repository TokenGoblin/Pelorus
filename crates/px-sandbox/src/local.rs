//! Where a program of the same user on the same computer connects to the browser (ADR 078):
//! a socket in the user's own runtime directory, or a named pipe that only that user can
//! open. Nothing here can be reached from another computer, and nothing listens until
//! [`Listener::open`].
//!
//! The name is the browser's own. Two windows cannot both have it.

use std::io;
use std::time::Duration;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

/// The end that programs connect to. It is gone with this.
pub struct Listener(os::Listener);

/// A connection. [`Stream::another`] gives a second handle to the same one, so that one
/// thread can read while another writes.
pub struct Stream(os::Stream);

impl Listener {
    /// Open it for programs of this user. `name` is a plain word.
    ///
    /// Fails when another window has it ([`io::ErrorKind::AddrInUse`]), and when there is
    /// no place that is only this user's.
    pub fn open(name: &str) -> io::Result<Listener> {
        plain(name)?;
        os::Listener::open(name).map(Listener)
    }

    /// The next program that connects, if one does in this time.
    pub fn accept(&mut self, at_most: Duration) -> io::Result<Option<Stream>> {
        Ok(self.0.accept(at_most)?.map(Stream))
    }
}

/// Connect to the window that has this name open.
pub fn connect(name: &str) -> io::Result<Stream> {
    plain(name)?;
    os::connect(name).map(Stream)
}

impl Stream {
    /// Another handle to the same connection.
    pub fn another(&self) -> io::Result<Stream> {
        self.0.another().map(Stream)
    }

    /// End it, for every handle: who reads from it is told that it is over.
    pub fn hang_up(&self) {
        self.0.hang_up();
    }
}

impl io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn plain(name: &str) -> io::Result<()> {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if (1..=64).contains(&name.len()) && name.bytes().all(is_plain) {
        return Ok(());
    }
    Err(io::ErrorKind::InvalidInput.into())
}

#[cfg(unix)]
mod unix {
    use std::fs::TryLockError;
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    pub(super) struct Listener {
        socket: UnixListener,
        path: PathBuf,
        _lock: std::fs::File,
    }

    pub(super) struct Stream(UnixStream);

    /// The directory that the session gives this user and nobody else
    /// (`XDG_RUNTIME_DIR`). It is looked at and not only believed.
    fn of_this_user(dir: &Path) -> io::Result<()> {
        let own = std::fs::metadata("/proc/self")?.uid();
        let it = std::fs::symlink_metadata(dir)?;
        if it.is_dir() && it.uid() == own && it.mode() & 0o077 == 0 {
            return Ok(());
        }
        Err(io::ErrorKind::PermissionDenied.into())
    }

    fn place(name: &str) -> io::Result<PathBuf> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let dir = dir.filter(|d| d.is_absolute());
        let dir = dir.ok_or(io::ErrorKind::NotFound)?;
        of_this_user(&dir)?;
        Ok(dir.join(name))
    }

    impl Listener {
        pub(super) fn open(name: &str) -> io::Result<Listener> {
            let dir = place(name)?;
            // A directory of its own, so that the socket is never there with wider rights
            // than it is to have.
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => of_this_user(&dir)?,
            }
            // Whoever has it, has it locked. A window that did not end well has not, and what
            // it left is taken away.
            let lock = std::fs::File::open(&dir)?;
            lock.try_lock().map_err(|e| match e {
                TryLockError::WouldBlock => io::ErrorKind::AddrInUse.into(),
                TryLockError::Error(e) => e,
            })?;
            let path = dir.join("socket");
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let socket = UnixListener::bind(&path)?;
            let listener = Listener {
                socket,
                path,
                _lock: lock,
            };
            let own = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&listener.path, own)?;
            listener.socket.set_nonblocking(true)?;
            Ok(listener)
        }

        pub(super) fn accept(&mut self, at_most: Duration) -> io::Result<Option<Stream>> {
            let until = Instant::now() + at_most;
            loop {
                match self.socket.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false)?;
                        return Ok(Some(Stream(stream)));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(None);
                }
                wait(&self.socket, left)?;
            }
        }
    }

    /// Wait until somebody connects, or for as long as this.
    fn wait(socket: &UnixListener, at_most: Duration) -> io::Result<()> {
        let mut one = libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Not zero for what is less than a millisecond, or it would go round and round.
        let ms = at_most.as_millis().max(1);
        let ms = libc::c_int::try_from(ms).unwrap_or(libc::c_int::MAX);
        // SAFETY: one descriptor, which is open for as long as `socket` is borrowed, and the
        // struct for it, which outlives the call.
        if unsafe { libc::poll(&raw mut one, 1, ms) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        Ok(())
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            if let Some(dir) = self.path.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    pub(super) fn connect(name: &str) -> io::Result<Stream> {
        let dir = place(name)?;
        of_this_user(&dir)?;
        UnixStream::connect(dir.join("socket")).map(Stream)
    }

    impl Stream {
        pub(super) fn another(&self) -> io::Result<Stream> {
            self.0.try_clone().map(Stream)
        }
        pub(super) fn hang_up(&self) {
            let _ = self.0.shutdown(Shutdown::Both);
        }
        pub(super) fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
        pub(super) fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_NO_DATA,
        ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
        GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{SECURITY_ATTRIBUTES, TOKEN_USER, TokenUser};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    use crate::windows::{OwnedHandle, own_token_information};

    /// How many programs may be connected at once: those that the browser takes, one that it
    /// is about to turn away, and one that is waited for.
    const MOST: u32 = 10;
    const BUFFER: u32 = 64 << 10;

    /// A pipe that several threads use at once.
    struct Pipe(OwnedHandle);

    // SAFETY: every call this module makes with the handle (ReadFile, WriteFile,
    // GetOverlappedResult, CancelIoEx, ConnectNamedPipe) may be made from several threads
    // at once on a handle opened with FILE_FLAG_OVERLAPPED, each with an OVERLAPPED and an
    // event of its own, which `Turn` gives them. The handle is closed once, by the last
    // `Arc` that has it.
    unsafe impl Sync for Pipe {}

    pub(super) struct Listener {
        name: Vec<u16>,
        rights: String,
        /// The pipe that the next program connects to.
        next: Pipe,
        /// That a program has connected is said here.
        turn: Turn,
    }

    pub(super) struct Stream {
        pipe: Arc<Pipe>,
        /// Somebody has hung up. What waits looks at this now and then, so that it is seen
        /// also by what begins to wait just afterwards.
        over: Arc<AtomicBool>,
        turn: Turn,
    }

    /// What one operation at a time is waited for with.
    struct Turn {
        event: OwnedHandle,
    }

    impl Turn {
        fn new() -> io::Result<Turn> {
            // SAFETY: no attributes, no name; a manual-reset event that is not set. The
            // result is checked and owned by nobody else.
            let event = unsafe { CreateEventW(null(), 1, 0, null()) };
            let event = OwnedHandle::from_nullable(event).ok_or_else(io::Error::last_os_error)?;
            Ok(Turn { event })
        }

        fn overlapped(&self) -> OVERLAPPED {
            OVERLAPPED {
                hEvent: self.event.raw(),
                ..OVERLAPPED::default()
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// The security identifier of the user this process runs as, in letters.
    fn user() -> io::Result<String> {
        let info = own_token_information(TokenUser).ok_or(io::ErrorKind::PermissionDenied)?;
        let mut text: *mut u16 = null_mut();
        // SAFETY: on success `info` begins with a TOKEN_USER, is aligned for it and
        // outlives the call; the SID it points to is inside `info`. `text` is live and
        // written on success with a block that LocalFree frees.
        let ok = unsafe {
            let user = info.as_ptr().cast::<TOKEN_USER>();
            ConvertSidToStringSidW((*user).User.Sid, &mut text)
        };
        if ok == 0 || text.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut units = Vec::new();
        for i in 0..256 {
            // SAFETY: `text` is a string that ends with a zero, and nothing behind that
            // zero is read. A SID in letters is shorter than 256.
            let unit = unsafe { *text.add(i) };
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        // SAFETY: allocated by the call above with LocalAlloc, as its documentation says,
        // and freed once.
        unsafe {
            LocalFree(text.cast());
        }
        String::from_utf16(&units).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    fn full_name(name: &str, user: &str) -> Vec<u16> {
        wide(&format!(r"\\.\pipe\{name}-{user}"))
    }

    /// One more pipe of this name, for this user and nobody else, and not from another
    /// computer.
    fn pipe(name: &[u16], rights: &str, first: bool) -> io::Result<Pipe> {
        let rights = wide(rights);
        let mut descriptor = null_mut();
        // SAFETY: `rights` ends with a zero and outlives the call. `descriptor` is live and
        // written on success with a block that LocalFree frees. The size is not asked for.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rights.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let first = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        // SAFETY: `name` ends with a zero; `attributes` and the descriptor it points to are
        // live during the call, which copies them.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                MOST,
                BUFFER,
                BUFFER,
                0,
                &attributes,
            )
        };
        let error = io::Error::last_os_error();
        // SAFETY: allocated by the conversion above, not used any more, and freed once.
        unsafe {
            LocalFree(descriptor);
        }
        owned(handle).ok_or(error)
    }

    fn owned(handle: HANDLE) -> Option<Pipe> {
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        OwnedHandle::from_nullable(handle).map(Pipe)
    }

    /// The number of an error, as the constants have it.
    fn code(error: &io::Error) -> u32 {
        error
            .raw_os_error()
            .and_then(|c| u32::try_from(c).ok())
            .unwrap_or(0)
    }

    impl Listener {
        pub(super) fn open(name: &str) -> io::Result<Listener> {
            let user = user()?;
            // Protected, so nothing is inherited; everything to this user, nothing to
            // anybody else.
            let rights = format!("D:P(A;;GA;;;{user})");
            let name = full_name(name, &user);
            // The first of its name: when there is one, another window has it, or a
            // program that only says it is one.
            let next = pipe(&name, &rights, true).map_err(|e| {
                if e.kind() == io::ErrorKind::PermissionDenied || code(&e) == ERROR_PIPE_BUSY {
                    io::ErrorKind::AddrInUse.into()
                } else {
                    e
                }
            })?;
            Ok(Listener {
                name,
                rights,
                next,
                turn: Turn::new()?,
            })
        }

        pub(super) fn accept(&mut self, at_most: Duration) -> io::Result<Option<Stream>> {
            if !connected(&self.next, &self.turn, at_most)? {
                return Ok(None);
            }
            // The next is there before this one is handed out, so the name stays ours.
            let after = pipe(&self.name, &self.rights, false).inspect_err(|_| {
                // It is turned away, or it would wait for an answer, and nobody else could
                // connect any more.
                // SAFETY: a live end of ours of a pipe, with no operation going on.
                unsafe {
                    DisconnectNamedPipe(self.next.0.raw());
                }
            })?;
            let pipe = std::mem::replace(&mut self.next, after);
            Ok(Some(Stream {
                pipe: Arc::new(pipe),
                over: Arc::default(),
                turn: Turn::new()?,
            }))
        }
    }

    /// Wait for a program to connect, but not for longer than this.
    fn connected(pipe: &Pipe, turn: &Turn, at_most: Duration) -> io::Result<bool> {
        let mut o = turn.overlapped();
        // SAFETY: `pipe` is live and opened for overlapped use. `o` is live until this
        // function returns, and it does not return while the operation goes on: it is
        // either over or cancelled and waited for below.
        let done = unsafe { ConnectNamedPipe(pipe.0.raw(), &mut o) };
        if done != 0 {
            return Ok(true);
        }
        match io::Error::last_os_error() {
            e if code(&e) == ERROR_PIPE_CONNECTED => return Ok(true),
            e if code(&e) == ERROR_IO_PENDING => {}
            // One that connected and was gone again before it was looked at.
            e if code(&e) == ERROR_NO_DATA => return Ok(true),
            e => return Err(e),
        }
        let ms = u32::try_from(at_most.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: a live event handle.
        let waited = unsafe { WaitForSingleObject(turn.event.raw(), ms) };
        if waited != WAIT_OBJECT_0 {
            // SAFETY: `o` belongs to the operation that is cancelled.
            unsafe {
                CancelIoEx(pipe.0.raw(), &o);
            }
        }
        // It may have connected just before it was cancelled.
        match finish(pipe, &mut o) {
            Ok(_) => Ok(true),
            Err(e) if code(&e) == ERROR_OPERATION_ABORTED && waited == WAIT_TIMEOUT => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Wait until an operation is over, however it ends.
    fn finish(pipe: &Pipe, o: &mut OVERLAPPED) -> io::Result<usize> {
        let mut moved = 0;
        // SAFETY: `o` is the OVERLAPPED that the operation was begun with on this handle,
        // with an event of its own; `moved` is live. This waits.
        let ok = unsafe { GetOverlappedResult(pipe.0.raw(), o, &mut moved, 1) };
        if ok == 0 {
            let error = io::Error::last_os_error();
            debug_assert_ne!(code(&error), ERROR_IO_INCOMPLETE);
            return Err(error);
        }
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    pub(super) fn connect(name: &str) -> io::Result<Stream> {
        let name = full_name(name, &user()?);
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            // SAFETY: `name` ends with a zero. No attributes and no template. Whoever has
            // the other end may learn who connects and may not act as them
            // (SECURITY_IDENTIFICATION).
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            let error = io::Error::last_os_error();
            if let Some(pipe) = owned(handle) {
                return Ok(Stream {
                    pipe: Arc::new(pipe),
                    over: Arc::default(),
                    turn: Turn::new()?,
                });
            }
            if code(&error) != ERROR_PIPE_BUSY || Instant::now() > until {
                return Err(error);
            }
            // SAFETY: `name` ends with a zero. Whether it came to anything is seen above.
            unsafe {
                WaitNamedPipeW(name.as_ptr(), 500);
            }
        }
    }

    impl Stream {
        pub(super) fn another(&self) -> io::Result<Stream> {
            Ok(Stream {
                pipe: Arc::clone(&self.pipe),
                over: Arc::clone(&self.over),
                turn: Turn::new()?,
            })
        }

        pub(super) fn hang_up(&self) {
            // Whoever waits hears it and lets go of the handle; with the last of them the
            // other side hears it too.
            self.over.store(true, Ordering::Release);
        }

        pub(super) fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let mut o = self.turn.overlapped();
            // SAFETY: `buf` is writable for `len` bytes and `o` is live; both stay so
            // until the operation is over, because `finish` waits for that before this
            // function returns.
            let done =
                unsafe { ReadFile(self.pipe.0.raw(), buf.as_mut_ptr(), len, null_mut(), &mut o) };
            match self.ended(done, &mut o) {
                Err(e) if is_over(&e) => Ok(0),
                other => other,
            }
        }

        pub(super) fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let mut o = self.turn.overlapped();
            // SAFETY: as in `read`, and `buf` is only read.
            let done =
                unsafe { WriteFile(self.pipe.0.raw(), buf.as_ptr(), len, null_mut(), &mut o) };
            match self.ended(done, &mut o) {
                Err(e) if is_over(&e) => Err(io::ErrorKind::BrokenPipe.into()),
                other => other,
            }
        }

        fn ended(&self, done: i32, o: &mut OVERLAPPED) -> io::Result<usize> {
            if done == 0 {
                let error = io::Error::last_os_error();
                if code(&error) != ERROR_IO_PENDING {
                    return Err(error);
                }
                loop {
                    // SAFETY: a live event handle, which the operation sets when it ends.
                    let waited = unsafe { WaitForSingleObject(self.turn.event.raw(), 100) };
                    if waited != WAIT_TIMEOUT {
                        break;
                    }
                    if self.over.load(Ordering::Acquire) {
                        // SAFETY: `o` belongs to the operation that is cancelled, and it is
                        // waited for below.
                        unsafe {
                            CancelIoEx(self.pipe.0.raw(), o);
                        }
                        break;
                    }
                }
            }
            finish(&self.pipe, o)
        }
    }

    /// The other side is gone, or this one has hung up.
    fn is_over(error: &io::Error) -> bool {
        [
            ERROR_BROKEN_PIPE,
            ERROR_PIPE_NOT_CONNECTED,
            ERROR_NO_DATA,
            ERROR_OPERATION_ABORTED,
        ]
        .contains(&code(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    const SOON: Duration = Duration::from_secs(10);

    /// A name of its own, and whether this computer has a place for it.
    fn open(what: &str) -> Option<(String, Listener)> {
        let name = format!("px-test-{what}-{}", std::process::id());
        match Listener::open(&name) {
            Ok(l) => Some((name, l)),
            // Without a session there is no directory that is the user's alone.
            Err(_) if cfg!(unix) && std::env::var_os("XDG_RUNTIME_DIR").is_none() => {
                eprintln!("no XDG_RUNTIME_DIR here");
                None
            }
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn local_what_one_writes_the_other_reads_both_ways_at_once() {
        let Some((name, mut l)) = open("both") else {
            return;
        };
        let theirs = std::thread::spawn(move || {
            let mut s = connect(&name).expect("connect");
            // It reads before anything is written, while it writes itself.
            let mut out = s.another().expect("another");
            let reads = std::thread::spawn(move || {
                let mut all = Vec::new();
                s.read_to_end(&mut all).expect("read");
                all
            });
            std::thread::sleep(Duration::from_millis(50));
            out.write_all(b"hello").expect("write");
            drop(out);
            reads.join().expect("reads")
        });
        let mut s = l.accept(SOON).expect("accept").expect("a program");
        let mut five = [0; 5];
        s.read_exact(&mut five).expect("read");
        assert_eq!(&five, b"hello");
        let much = vec![7; 1 << 20];
        s.write_all(&much).expect("write");
        // What is written arrives before the end does.
        std::thread::sleep(Duration::from_millis(200));
        drop(s);
        assert!(theirs.join().expect("theirs") == much);
    }

    #[test]
    fn local_nobody_comes_and_there_is_only_one_of_a_name() {
        let Some((name, mut l)) = open("one") else {
            return;
        };
        let none = l.accept(Duration::from_millis(30)).expect("accept");
        assert!(none.is_none());
        let kind = Listener::open(&name).err().map(|e| e.kind());
        assert_eq!(kind, Some(io::ErrorKind::AddrInUse));
        // Looking for the other one must not have used up the place.
        while l
            .accept(Duration::from_millis(30))
            .expect("accept")
            .is_some()
        {}
        let c = connect(&name).expect("connect");
        assert!(l.accept(SOON).expect("accept").is_some());
        drop(c);
        drop(l);
        assert!(connect(&name).is_err());
        assert!(Listener::open(&name).is_ok(), "the name is free again");
    }

    /// Programs that stay, and more of them than there can be: whoever is too many is told,
    /// and when they are gone others can come.
    #[test]
    fn local_too_many_are_turned_away_and_the_door_stays_open() {
        let Some((name, mut l)) = open("crowd") else {
            return;
        };
        let mut here = Vec::new();
        for _ in 0..9 {
            let c = connect(&name).expect("connect");
            here.push((c, l.accept(SOON).expect("accept")));
        }
        if cfg!(windows) {
            let mut more = connect(&name).expect("connect");
            assert!(l.accept(SOON).is_err());
            assert_eq!(more.read(&mut [0; 8]).unwrap_or(0), 0);
        }
        drop(here);
        // The door is waited at while they come, as the browser does.
        let comes = std::thread::spawn(move || connect(&name));
        assert!(l.accept(SOON).expect("accept").is_some());
        assert!(comes.join().expect("comes").is_ok());
    }

    #[test]
    fn local_hanging_up_ends_a_read() {
        let Some((name, mut l)) = open("hang") else {
            return;
        };
        let mut c = connect(&name).expect("connect");
        let s = l.accept(SOON).expect("accept").expect("a program");
        let mut reads = s.another().expect("another");
        let t = std::thread::spawn(move || reads.read(&mut [0; 8]));
        std::thread::sleep(Duration::from_millis(100));
        s.hang_up();
        assert_eq!(t.join().expect("reads").expect("an end"), 0);
        drop(s);
        assert_eq!(c.read(&mut [0; 8]).expect("an end"), 0);
    }

    #[test]
    fn local_only_plain_names_are_names() {
        for bad in ["", "a/b", "..", r"a\b", "a b", &"x".repeat(65)] {
            let kind = connect(bad).err().map(|e| e.kind());
            assert_eq!(kind, Some(io::ErrorKind::InvalidInput), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_the_socket_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let Some((name, l)) = open("mode") else {
            return;
        };
        let dir = std::env::var_os("XDG_RUNTIME_DIR").expect("a directory");
        let dir = std::path::PathBuf::from(dir).join(&name);
        let mode = |p: &std::path::Path| {
            let it = std::fs::metadata(p).expect("there");
            it.permissions().mode() & 0o777
        };
        assert_eq!((mode(&dir), mode(&dir.join("socket"))), (0o700, 0o600));
        drop(l);
        assert!(!dir.exists());
        // One that was left behind by a window that did not end well is taken over.
        std::fs::create_dir(&dir).expect("a directory");
        let open = |mode| std::fs::set_permissions(&dir, PermissionsExt::from_mode(mode));
        open(0o700).expect("its rights");
        drop(std::os::unix::net::UnixListener::bind(dir.join("socket")).expect("a socket"));
        assert!(connect(&name).is_err());
        drop(Listener::open(&name).expect("open"));
        // One that others could have put something in is not.
        std::fs::create_dir(&dir).expect("a directory");
        open(0o777).expect("its rights");
        assert!(Listener::open(&name).is_err() && connect(&name).is_err());
        std::fs::remove_dir(&dir).expect("gone");
    }
}
