//! The profile: the one directory a window keeps things in between runs, what the reader
//! has chosen, and the cookies kept there if they chose that (ADR 054).
//!
//! [`Profile`] is what `px-net` keeps cookies with ([`Keep`]): a partition's are read
//! when it is first visited and written when they have changed. What is kept is less
//! than what is asked for:
//!
//! - nothing at all, unless the reader has turned it on ([`Settings::remember_sites`]);
//! - a cookie with an expiry, of the site being visited. A session cookie, and
//!   anything a third party sets, ends with the window;
//! - only while this process holds the profile's lock. The store has one opener at a
//!   time (see the crate documentation), and a second window that wrote to it would
//!   damage both.
//!
//! Every failure here has one answer: nothing is remembered. A page is never refused
//! because its cookies could not be read.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use px_net::cookie::{Cookie, Jar};
use px_net::partition::{Origin, PartitionKey};
use px_net::psl::PublicSuffixList;
use px_net::secure::Keep;

use crate::cookies;
use crate::error::StoreError;
use crate::migrate::{MigrateError, migrate_default};
use crate::store::Store;

/// The file whose lock says that a window has the profile.
const LOCK_NAME: &str = "lock";
/// The file that says what the reader chose.
const SETTINGS_NAME: &str = "settings";
/// The directory of the [`Store`] in it.
const STORE_DIR: &str = "store";

/// Why there is no profile.
#[derive(Debug)]
pub enum ProfileError {
    /// Another window has it.
    InUse,
    /// The directory could not be made, or made private.
    Io(io::Error),
    /// A profile under an older name of the product could not be carried over.
    Migrate(MigrateError),
    /// What was kept is not used any more, but is still there.
    Left(io::Error),
    /// What is kept in it could not be read. It is left as it was.
    Store(StoreError),
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse => write!(f, "another window is using the profile"),
            Self::Io(e) => write!(f, "the profile directory: {e}"),
            Self::Left(e) => write!(f, "deleting what was kept: {e}"),
            Self::Migrate(e) => write!(f, "carrying the old profile over: {e}"),
            Self::Store(e) => write!(f, "the profile's store: {e}"),
        }
    }
}

impl std::error::Error for ProfileError {}

/// What of the profile can be read and changed.
#[derive(Debug, Default)]
struct Open {
    /// Held for as long as this value is. `None` while there is no directory, because
    /// nothing has been changed from what it is without one.
    lock: Option<File>,
    settings: Settings,
    /// Only with [`Settings::remember_sites`].
    store: Option<Store>,
}

/// The profile of this process.
#[derive(Debug)]
pub struct Profile {
    dir: PathBuf,
    open: Mutex<Open>,
}

/// Where the operating system wants a user's own application data: the parent of the
/// profile directory. `None` when it does not say.
#[must_use]
pub fn default_root() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            // The XDG specification: a relative one is to be ignored.
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        // Not the roaming one: a sign-in belongs to a machine.
        var("LOCALAPPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
    }
}

/// Make `dir` if it is not there, for its owner alone.
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let now = fs::metadata(dir)?.permissions().mode() & 0o777;
        if now != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

impl Profile {
    /// Open the profile in `root` (see [`default_root`]). Where there is none, none is
    /// made: that waits for something to keep.
    pub fn open(root: &Path) -> Result<Self, ProfileError> {
        let dir = root.join(px_brand::CONFIG_DIR);
        // Before anything is made: a new directory would look like a profile in use.
        migrate_default(root).map_err(ProfileError::Migrate)?;
        let mut open = Open::default();
        if dir.exists() {
            open.lock = Some(take(&dir)?);
            open.settings = Settings::read(&dir.join(SETTINGS_NAME)).map_err(ProfileError::Io)?;
            if open.settings.remember_sites {
                open.store = Some(open_store(&dir)?);
            } else {
                // What a window that was cut off in the middle of it did not delete.
                delete(&dir.join(STORE_DIR)).map_err(ProfileError::Io)?;
            }
        }
        Ok(Self {
            dir,
            open: Mutex::new(open),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the reader has chosen.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.inner().settings
    }

    /// Keep sites' cookies from one window to the next, or delete what is kept and keep
    /// no more. Nothing has changed when this fails, but for one case: the files are not
    /// used any more and could not all be deleted, which is then tried again whenever
    /// the profile is opened.
    pub fn set_remember_sites(&self, remember: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if remember == open.settings.remember_sites {
            return Ok(());
        }
        if open.lock.is_none() {
            private_dir(&self.dir).map_err(ProfileError::Io)?;
            open.lock = Some(take(&self.dir)?);
        }
        let settings = Settings {
            remember_sites: remember,
        };
        let store = remember.then(|| open_store(&self.dir)).transpose()?;
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        // The old one is closed here, before its files are deleted.
        open.store = store;
        if !remember {
            delete(&self.dir.join(STORE_DIR)).map_err(ProfileError::Left)?;
        }
        Ok(())
    }
}

fn open_store(dir: &Path) -> Result<Store, ProfileError> {
    Store::open(&dir.join(STORE_DIR)).map_err(ProfileError::Store)
}

/// Lock the profile in `dir`, whose permissions are put right if they are not.
fn take(dir: &Path) -> Result<File, ProfileError> {
    private_dir(dir).map_err(ProfileError::Io)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_NAME))
        .map_err(ProfileError::Io)?;
    lock.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => ProfileError::InUse,
        TryLockError::Error(e) => ProfileError::Io(e),
    })?;
    Ok(lock)
}

/// Delete a directory of ours, if it is there.
fn delete(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// What the reader can choose. The default of each is what tells others least and keeps
/// least, and a file that says nothing of one, or cannot be read as saying it, means the
/// default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Sites' cookies are kept when the window closes, and shared among a site's own
    /// hosts (ADR 054).
    pub remember_sites: bool,
}

impl Settings {
    fn read(path: &Path) -> io::Result<Settings> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Settings::parse(&text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e),
        }
    }

    /// One `name = value` to a line.
    fn parse(text: &str) -> Settings {
        let on = |name: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .any(|(n, v)| n.trim() == name && v.trim() == "on")
        };
        Settings {
            remember_sites: on("remember-sites"),
        }
    }

    /// Replace the file, whole or not at all. With nothing but defaults there is none.
    fn write(self, path: &Path) -> io::Result<()> {
        if self == Settings::default() {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let new = path.with_extension("new");
        fs::write(&new, "remember-sites = on\n")?;
        fs::rename(&new, path)
    }
}

/// The key a partition's cookies are stored under: its site's own.
fn home(psl: &PublicSuffixList, key: &PartitionKey) -> Option<PartitionKey> {
    let site = key.top_level_site();
    PartitionKey::new(psl, site, Origin::new("https", site, 443)?)
}

/// Whether `cookie` belongs to the site of the partition, and not to a third party in
/// it.
fn first_party(cookie: &Cookie, site: &str) -> bool {
    cookie.domain == site
        || cookie
            .domain
            .strip_suffix(site)
            .is_some_and(|under| under.ends_with('.'))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Keep for Profile {
    fn load(&self, psl: &PublicSuffixList, key: &PartitionKey, jar: &mut Jar) {
        if let Some(home) = home(psl, key)
            && let Some(store) = &self.inner().store
        {
            cookies::load(store, psl, &home, jar, unix_now(), false);
        }
    }

    fn save(&self, psl: &PublicSuffixList, key: &PartitionKey, cookies: &[Cookie]) {
        let Some(home) = home(psl, key) else { return };
        let kept: Vec<&Cookie> = cookies
            .iter()
            .filter(|c| c.expires_at.is_some() && first_party(c, key.top_level_site()))
            .collect();
        // A full disk or a full store keeps what it had.
        if let Some(store) = &mut self.inner().store {
            let _ = cookies::save(store, &home, &kept, Instant::now(), unix_now());
        }
    }
}
