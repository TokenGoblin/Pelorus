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
use std::io::{self, Write};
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
use crate::places::{Bookmarks, History, Tabs};
use crate::store::Store;

/// The file whose lock says that a window has the profile.
const LOCK_NAME: &str = "lock";
/// The file that says what the reader chose.
const SETTINGS_NAME: &str = "settings";
/// The reader's bookmarks.
const BOOKMARKS_NAME: &str = "bookmarks";
/// Where the reader has been, with [`Settings::keep_history`].
const HISTORY_NAME: &str = "history";
/// The tabs that were open, with [`Settings::keep_tabs`].
const TABS_NAME: &str = "tabs";
/// What programs that used the browser did, and what they did before that.
const PROGRAMS_NAME: &str = "programs.log";
const PROGRAMS_BEFORE: &str = "programs.old.log";
/// How large the first gets before it becomes the second.
const MAX_LOG: u64 = 1 << 20;
/// The longest line in it.
const MAX_LINE: usize = 2 << 10;
/// The largest of the text files that is read.
const MAX_TEXT: u64 = 64 << 20;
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
            if !open.settings.keep_history {
                delete_file(&dir.join(HISTORY_NAME)).map_err(ProfileError::Io)?;
            }
            if !open.settings.keep_tabs {
                delete_file(&dir.join(TABS_NAME)).map_err(ProfileError::Io)?;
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
        self.make(&mut open)?;
        let settings = Settings {
            remember_sites: remember,
            ..open.settings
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

    /// Make the directory, if there is none, and have it as ours.
    fn make(&self, open: &mut Open) -> Result<(), ProfileError> {
        if open.lock.is_none() {
            open.lock = Some(take(&self.dir)?);
        }
        Ok(())
    }

    /// Keep history from one window to the next, or delete what is kept and keep no
    /// more. It fails as [`Profile::set_remember_sites`] does.
    pub fn set_keep_history(&self, keep: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if keep == open.settings.keep_history {
            return Ok(());
        }
        self.make(&mut open)?;
        let settings = Settings {
            keep_history: keep,
            ..open.settings
        };
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        if !keep {
            delete_file(&self.dir.join(HISTORY_NAME)).map_err(ProfileError::Left)?;
        }
        Ok(())
    }

    /// Have words that are no address go to who was picked last, or have the reader asked each
    /// time and forget who that was. It fails as [`Profile::set_remember_sites`] does.
    pub fn set_same_search(&self, same: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if same == open.settings.same_search {
            return Ok(());
        }
        self.make(&mut open)?;
        let settings = Settings {
            same_search: same,
            search: None,
            ..open.settings
        };
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        Ok(())
    }

    /// Have the window light, or dark. It fails as [`Profile::set_remember_sites`] does.
    pub fn set_light(&self, light: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if light == open.settings.light {
            return Ok(());
        }
        self.make(&mut open)?;
        let settings = Settings {
            light,
            ..open.settings
        };
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        Ok(())
    }

    /// The reader has picked who to ask. That is kept with [`Settings::same_search`] only.
    pub fn picked_search(&self, who: Search) {
        let mut open = self.inner();
        if !open.settings.same_search || open.settings.search == Some(who) {
            return;
        }
        let settings = Settings {
            search: Some(who),
            ..open.settings
        };
        // If it can't be kept they are asked the next time.
        let _ = settings.write(&self.dir.join(SETTINGS_NAME));
        open.settings = settings;
    }

    /// Keep the tabs that are open from one window to the next, or delete what is kept and keep
    /// no more. It fails as [`Profile::set_remember_sites`] does.
    pub fn set_keep_tabs(&self, keep: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if keep == open.settings.keep_tabs {
            return Ok(());
        }
        self.make(&mut open)?;
        let settings = Settings {
            keep_tabs: keep,
            ..open.settings
        };
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        if !keep {
            delete_file(&self.dir.join(TABS_NAME)).map_err(ProfileError::Left)?;
        }
        Ok(())
    }

    /// The tabs that were open the last time, by window: none, unless the reader turned it on.
    #[must_use]
    pub fn tabs(&self) -> Vec<Tabs> {
        let open = self.inner();
        if !open.settings.keep_tabs {
            return Vec::new();
        }
        // Those that cannot be read are no reason not to go on without them.
        read_text(&self.dir.join(TABS_NAME))
            .map(|t| Tabs::parse(&t))
            .unwrap_or_default()
    }

    /// Keep these in place of those that were, if any are to be.
    pub fn save_tabs(&self, all: &[Tabs]) -> Result<(), ProfileError> {
        let open = self.inner();
        if !open.settings.keep_tabs {
            return Ok(());
        }
        replace(&self.dir.join(TABS_NAME), &Tabs::to_text(all)).map_err(ProfileError::Io)
    }

    /// Have pages do without what is there to follow the reader, or have everything.
    pub fn set_block_trackers(&self, block: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if block == open.settings.block_trackers {
            return Ok(());
        }
        self.make(&mut open)?;
        let settings = Settings {
            block_trackers: block,
            ..open.settings
        };
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        Ok(())
    }

    /// Let programs on this computer use the browser, or no longer.
    pub fn set_let_programs(&self, let_them: bool) -> Result<(), ProfileError> {
        let mut open = self.inner();
        if let_them == open.settings.let_programs {
            return Ok(());
        }
        self.make(&mut open)?;
        let settings = Settings {
            let_programs: let_them,
            ..open.settings
        };
        settings
            .write(&self.dir.join(SETTINGS_NAME))
            .map_err(ProfileError::Io)?;
        open.settings = settings;
        Ok(())
    }

    /// Note down what a program did or was not let do: one line, after those there are, with
    /// the time before it. It is for the reader, and nothing here reads it.
    pub fn note_program(&self, what: &str) -> Result<(), ProfileError> {
        let mut open = self.inner();
        self.make(&mut open)?;
        let path = self.dir.join(PROGRAMS_NAME);
        let write = || -> io::Result<()> {
            if fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_LOG) {
                fs::rename(&path, self.dir.join(PROGRAMS_BEFORE))?;
            }
            // One line, whatever a program calls itself.
            let mut line: String = what
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            line.truncate(line.floor_char_boundary(MAX_LINE));
            let mut log = File::options().create(true).append(true).open(&path)?;
            writeln!(log, "{}  {line}", stamp(unix_now()))
        };
        write().map_err(ProfileError::Io)
    }

    /// The bookmarks. An error is a file that is there and cannot be read, which is then
    /// not to be written over.
    pub fn bookmarks(&self) -> Result<Bookmarks, ProfileError> {
        let _held = self.inner();
        read_text(&self.dir.join(BOOKMARKS_NAME))
            .map(|t| Bookmarks::parse(&t))
            .map_err(ProfileError::Io)
    }

    /// Keep these in place of those there were.
    pub fn save_bookmarks(&self, all: &Bookmarks) -> Result<(), ProfileError> {
        let mut open = self.inner();
        self.make(&mut open)?;
        let path = self.dir.join(BOOKMARKS_NAME);
        if all.list().is_empty() {
            return delete_file(&path).map_err(ProfileError::Io);
        }
        replace(&path, &all.to_text()).map_err(ProfileError::Io)
    }

    /// What is kept of where the reader has been: nothing, unless they turned it on.
    #[must_use]
    pub fn history(&self) -> History {
        let open = self.inner();
        if !open.settings.keep_history {
            return History::default();
        }
        // One that cannot be read is no reason not to go on without it.
        read_text(&self.dir.join(HISTORY_NAME))
            .map(|t| History::parse(&t))
            .unwrap_or_default()
    }

    /// Keep this in place of what was kept, if any is to be.
    pub fn save_history(&self, all: &History) -> Result<(), ProfileError> {
        let open = self.inner();
        if !open.settings.keep_history {
            return Ok(());
        }
        replace(&self.dir.join(HISTORY_NAME), &all.to_text()).map_err(ProfileError::Io)
    }
}

/// The text in a file of ours, or none if there is no file.
fn read_text(path: &Path) -> io::Result<String> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
        Ok(m) if m.len() > MAX_TEXT => return Err(io::ErrorKind::FileTooLarge.into()),
        Ok(_) => {}
    }
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

/// Put `text` in a file of ours, whole or not at all.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}

/// Delete a file of ours, and the one it was being replaced by, if they are there.
fn delete_file(path: &Path) -> io::Result<()> {
    for path in [path.with_extension("new"), path.to_path_buf()] {
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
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

/// Who is asked about words that are no address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    Bing,
    Brave,
    DuckDuckGo,
    Ecosia,
    Google,
    Mojeek,
    Startpage,
}

impl Search {
    pub const ALL: [Search; 7] = [
        Search::Bing,
        Search::Brave,
        Search::DuckDuckGo,
        Search::Ecosia,
        Search::Google,
        Search::Mojeek,
        Search::Startpage,
    ];

    /// What it is called in the file.
    fn key(self) -> &'static str {
        match self {
            Self::Bing => "bing",
            Self::Brave => "brave",
            Self::DuckDuckGo => "duckduckgo",
            Self::Ecosia => "ecosia",
            Self::Google => "google",
            Self::Mojeek => "mojeek",
            Self::Startpage => "startpage",
        }
    }
}

/// What the reader can choose. The default of each is what tells others least and keeps
/// least, and a file that says nothing of one, or cannot be read as saying it, means the
/// default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Sites' cookies are kept when the window closes (ADR 054).
    pub remember_sites: bool,
    /// Where the reader has been is kept when the window closes (ADR 056).
    pub keep_history: bool,
    /// The tabs that are open are there again the next time (ADR 111).
    pub keep_tabs: bool,
    /// Words that are no address go to who was picked last, without a question (ADR 113).
    pub same_search: bool,
    /// Who that is, once somebody was picked.
    pub search: Option<Search>,
    /// Pages do without what is there to follow the reader (ADR 058).
    pub block_trackers: bool,
    /// Programs on this computer may use the browser (ADR 078).
    pub let_programs: bool,
    /// The window is light and not dark.
    pub light: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            remember_sites: false,
            keep_history: false,
            keep_tabs: false,
            same_search: false,
            search: None,
            block_trackers: true,
            let_programs: false,
            light: false,
        }
    }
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
        let says = |name: &str, what: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .any(|(n, v)| n.trim() == name && v.trim() == what)
        };
        Settings {
            remember_sites: says("remember-sites", "on"),
            keep_history: says("keep-history", "on"),
            keep_tabs: says("keep-tabs", "on"),
            same_search: says("same-search", "on"),
            search: Search::ALL.into_iter().find(|s| says("search", s.key())),
            block_trackers: !says("block-trackers", "off"),
            let_programs: says("let-programs", "on"),
            light: says("light-window", "on"),
        }
    }

    /// Replace the file, whole or not at all. With nothing but defaults there is none.
    fn write(self, path: &Path) -> io::Result<()> {
        if self == Settings::default() {
            return delete_file(path);
        }
        let mut text = String::new();
        for (name, on) in [
            ("remember-sites", self.remember_sites),
            ("keep-history", self.keep_history),
            ("keep-tabs", self.keep_tabs),
            ("same-search", self.same_search),
            ("let-programs", self.let_programs),
            ("light-window", self.light),
        ] {
            if on {
                text.push_str(name);
                text.push_str(" = on\n");
            }
        }
        if let Some(who) = self.search {
            text.push_str(&format!("search = {}\n", who.key()));
        }
        if !self.block_trackers {
            text.push_str("block-trackers = off\n");
        }
        replace(path, &text)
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

/// A time as it is written in a log.
fn stamp(unix: u64) -> String {
    let (day, of_day) = (unix / 86_400, unix % 86_400);
    // The civil date from a number of days (Hinnant), with years that begin in March.
    let z = day + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    let (h, min, s) = (of_day / 3_600, of_day / 60 % 60, of_day % 60);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02} UTC")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_as_a_date() {
        assert_eq!(stamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(stamp(951_827_696), "2000-02-29 12:34:56 UTC");
        assert_eq!(stamp(1_798_071_357), "2026-12-24 00:15:57 UTC");
        assert_eq!(stamp(4_107_542_399), "2100-02-28 23:59:59 UTC");
        assert_eq!(stamp(4_107_542_400), "2100-03-01 00:00:00 UTC");
    }
}
