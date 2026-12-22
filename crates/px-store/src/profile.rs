//! The profile: the one directory a window keeps things in between runs, and the
//! cookies kept there (ADR 054).
//!
//! [`Profile`] is what `px-net` keeps cookies with ([`Keep`]): a partition's are read
//! when it is first visited and written when they have changed. What is kept is less
//! than what is asked for:
//!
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
    /// What is kept in it could not be read. It is left as it was.
    Store(StoreError),
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse => write!(f, "another window is using the profile"),
            Self::Io(e) => write!(f, "the profile directory: {e}"),
            Self::Migrate(e) => write!(f, "carrying the old profile over: {e}"),
            Self::Store(e) => write!(f, "the profile's store: {e}"),
        }
    }
}

impl std::error::Error for ProfileError {}

/// A profile directory that is this process's to use.
#[derive(Debug)]
pub struct Profile {
    store: Mutex<Store>,
    /// Held for as long as this value is.
    _lock: File,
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
    /// Open the profile in `root` (see [`default_root`]), making it if there is none.
    pub fn open(root: &Path) -> Result<Self, ProfileError> {
        let dir = root.join(px_brand::CONFIG_DIR);
        // Before anything is made: a new directory would look like a profile in use.
        migrate_default(root).map_err(ProfileError::Migrate)?;
        private_dir(&dir).map_err(ProfileError::Io)?;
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
        let store = Store::open(&dir.join(STORE_DIR)).map_err(ProfileError::Store)?;
        Ok(Self {
            store: Mutex::new(store),
            _lock: lock,
        })
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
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
        if let Some(home) = home(psl, key) {
            cookies::load(&self.store(), psl, &home, jar, unix_now(), false);
        }
    }

    fn save(&self, psl: &PublicSuffixList, key: &PartitionKey, cookies: &[Cookie]) {
        let Some(home) = home(psl, key) else { return };
        let kept: Vec<&Cookie> = cookies
            .iter()
            .filter(|c| c.expires_at.is_some() && first_party(c, key.top_level_site()))
            .collect();
        // A full disk or a full store keeps what it had.
        let _ = cookies::save(&mut self.store(), &home, &kept, Instant::now(), unix_now());
    }
}
