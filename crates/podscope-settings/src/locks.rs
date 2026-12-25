//! Which clusters are read-only in Podscope.
//!
//! This has a file of its own, `locks.json`. With the other settings, a lock
//! could get lost: two Podscopes overwrite each other's settings, older
//! versions drop what they do not know, and a file that cannot be read counts
//! as empty.
//!
//! A cluster is known by the address of its API server, because several
//! contexts can lead to the same one.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Whether a cluster can be changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lock {
    #[default]
    Open,
    /// Only until this Podscope closes.
    OpenForNow,
    ReadOnly,
}

impl Lock {
    pub fn is_read_only(self) -> bool {
        self == Self::ReadOnly
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct File {
    /// Whether a cluster is read-only, by the address of its API server.
    read_only: BTreeMap<String, bool>,
    /// What counts for clusters that are not named. True after a file that
    /// could not be read, which may have locked any of them.
    #[serde(default)]
    all_others: bool,
}

/// The locks in one file.
pub struct Locks {
    /// `None` if there is no place for settings.
    path: Option<PathBuf>,
    open_for_now: Mutex<HashSet<String>>,
    /// Only one change of the file at a time.
    writing: Mutex<()>,
    /// What was read for drawing, and when.
    drawn: Mutex<Option<(Instant, Known)>>,
}

/// Everything there is to know about locks at one moment. Without a file, it
/// could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    file: Option<File>,
    open_for_now: HashSet<String>,
}

impl Known {
    /// Without the file, everything counts as read-only.
    pub fn is_readable(&self) -> bool {
        self.file.is_some()
    }

    pub fn of(&self, server: &str) -> Lock {
        let server = address(server);
        if self.open_for_now.contains(&server) {
            return Lock::OpenForNow;
        }
        let is_read_only = match &self.file {
            Some(file) => *file.read_only.get(&server).unwrap_or(&file.all_others),
            None => true,
        };
        match is_read_only {
            true => Lock::ReadOnly,
            false => Lock::Open,
        }
    }
}

impl Locks {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            open_for_now: Mutex::default(),
            writing: Mutex::default(),
            drawn: Mutex::default(),
        }
    }

    /// Reads the file, so that a lock of another Podscope counts at once. If
    /// it cannot be read, everything is locked.
    pub fn of(&self, server: &str) -> Lock {
        self.known().of(server)
    }

    /// Like [`Locks::of`], but up to half a second old. For drawing, which asks
    /// many times in a row.
    pub fn drawn(&self, server: &str) -> Lock {
        self.with_drawn(|known| known.of(server))
    }

    /// Like [`Locks::drawn`], or `None` if the cluster is only locked because
    /// the file cannot be read. That can be over in a moment.
    pub fn if_known(&self, server: &str) -> Option<Lock> {
        self.with_drawn(|known| {
            let lock = known.of(server);
            (known.is_readable() || !lock.is_read_only()).then_some(lock)
        })
    }

    fn with_drawn<T>(&self, look: impl FnOnce(&Known) -> T) -> T {
        let mut drawn = self.drawn.lock().unwrap();
        let is_new = |at: &Instant| at.elapsed() < Duration::from_millis(500);
        match &*drawn {
            Some((at, known)) if is_new(at) => look(known),
            _ => {
                let known = self.known();
                let seen = look(&known);
                *drawn = Some((Instant::now(), known));
                seen
            }
        }
    }

    pub fn known(&self) -> Known {
        Known {
            file: self.read().ok(),
            open_for_now: self.open_for_now.lock().unwrap().clone(),
        }
    }

    /// Why the file cannot be used, if so.
    pub fn problem(&self) -> Option<String> {
        self.read().err().map(|e| e.to_string())
    }

    /// Changes the lock of a cluster. Nothing changes if that cannot be saved.
    pub fn set(&self, server: &str, lock: Lock) -> io::Result<()> {
        let result = self.save(server, lock);
        *self.drawn.lock().unwrap() = None;
        result
    }

    fn save(&self, server: &str, lock: Lock) -> io::Result<()> {
        let server = address(server);
        if lock == Lock::OpenForNow {
            self.open_for_now.lock().unwrap().insert(server);
            return Ok(());
        }
        let _writing = self.writing.lock().unwrap();
        let mut file = match self.read() {
            Ok(file) => file,
            // What it said is lost.
            Err(e) if is_broken(&e) => File {
                all_others: true,
                ..File::default()
            },
            // The file may well be fine, and another program is using it.
            Err(e) => return Err(e),
        };
        let is_read_only = lock.is_read_only();
        if is_read_only == file.all_others {
            file.read_only.remove(&server);
        } else {
            file.read_only.insert(server.clone(), is_read_only);
        }
        self.write(&file)?;
        self.open_for_now.lock().unwrap().remove(&server);
        Ok(())
    }

    fn read(&self) -> io::Result<File> {
        let Some(path) = &self.path else {
            return Ok(File::default());
        };
        match read_shared(path) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(File::default()),
            Err(e) => Err(e),
        }
    }

    fn write(&self, file: &File) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Err(io::Error::other("There is no folder for settings"));
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Written aside first, so that a crash cannot leave half a file.
        let partial = path.with_extension(format!("json.{}", std::process::id()));
        std::fs::write(&partial, serde_json::to_string_pretty(file)?)?;
        std::fs::rename(&partial, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })
    }
}

/// Whether the file could be read, but makes no sense.
fn is_broken(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::InvalidData | ErrorKind::UnexpectedEof
    )
}

/// Another program can have the file open right now, or another Podscope can be
/// replacing it. Windows reports both as errors, of several kinds.
fn read_shared(path: &Path) -> io::Result<String> {
    let mut tries = 0;
    loop {
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() != ErrorKind::NotFound && !is_broken(&e) && tries < 5 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

/// The address of an API server as it is saved. It can be written in several
/// ways that mean the same.
fn address(server: &str) -> String {
    let server = server.trim().trim_end_matches('/');
    let Some((scheme, rest)) = server.split_once("://") else {
        return server.to_ascii_lowercase();
    };
    let scheme = scheme.to_ascii_lowercase();
    let (host, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let host = host.to_ascii_lowercase();
    let usual = match scheme.as_str() {
        "https" => ":443",
        "http" => ":80",
        _ => "",
    };
    let host = host.strip_suffix(usual).unwrap_or(&host);
    format!("{scheme}://{host}{path}")
}

/// Whether both addresses are of the same API server.
pub fn is_same_server(one: &str, other: &str) -> bool {
    address(one) == address(other)
}

static LOCKS: OnceLock<Locks> = OnceLock::new();

/// The locks of this user.
pub fn locks() -> &'static Locks {
    LOCKS.get_or_init(|| Locks::new(folder().map(|dir| dir.join("locks.json"))))
}

#[cfg(not(feature = "test-support"))]
use super::app_dir as folder;

/// Of its own for each test program, so that no test changes the locks of
/// whoever runs it.
#[cfg(feature = "test-support")]
fn folder() -> Option<PathBuf> {
    let own = format!("podscope-tests-{}", std::process::id());
    Some(std::env::temp_dir().join(own))
}

#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!("a Podscope with the locks of the tests must not be released");

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "https://home.example:6443";
    const WORK: &str = "https://work.example";

    /// A file that is gone after the test.
    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let dir = format!("podscope-locks-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(dir);
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("locks.json")
        }

        /// A Podscope that uses the file.
        fn locks(&self) -> Locks {
            Locks::new(Some(self.file()))
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_lock_counts_in_every_podscope_at_once() {
        let place = Place::new("shared");
        let (one, other) = (place.locks(), place.locks());
        assert_eq!(one.of(HOME), Lock::Open);
        one.set(HOME, Lock::ReadOnly).unwrap();
        assert_eq!(other.of(HOME), Lock::ReadOnly);
        assert_eq!(other.of(WORK), Lock::Open);
        // Both keep what the other one saved.
        other.set(WORK, Lock::ReadOnly).unwrap();
        assert_eq!(one.of(HOME), Lock::ReadOnly);
        other.set(HOME, Lock::Open).unwrap();
        assert_eq!((one.of(HOME), one.of(WORK)), (Lock::Open, Lock::ReadOnly));
        // What is drawn changes at once where the user changed it.
        assert_eq!(one.drawn(HOME), Lock::Open);
        one.set(HOME, Lock::ReadOnly).unwrap();
        assert_eq!(one.drawn(HOME), Lock::ReadOnly);
    }

    #[test]
    fn open_for_now_is_not_saved() {
        let place = Place::new("for-now");
        let locks = place.locks();
        locks.set(HOME, Lock::ReadOnly).unwrap();
        locks.set(HOME, Lock::OpenForNow).unwrap();
        assert_eq!(locks.of(HOME), Lock::OpenForNow);
        assert_eq!(place.locks().of(HOME), Lock::ReadOnly);
        locks.set(HOME, Lock::ReadOnly).unwrap();
        assert_eq!(locks.of(HOME), Lock::ReadOnly);
    }

    #[test]
    fn a_file_that_cannot_be_read_locks_everything_until_the_user_decides() {
        let place = Place::new("unreadable");
        let locks = place.locks();
        locks.set(WORK, Lock::ReadOnly).unwrap();
        assert_eq!(locks.problem(), None);
        for broken in ["", "{", "[]", "{\"all_others\": 1}"] {
            std::fs::write(place.file(), broken).unwrap();
            assert!(locks.problem().is_some(), "{broken}");
            assert_eq!(locks.of(HOME), Lock::ReadOnly, "{broken}");
        }
        locks.set(HOME, Lock::Open).unwrap();
        assert_eq!(locks.of(HOME), Lock::Open);
        // Nobody knows whether these were locked.
        assert_eq!(locks.of(WORK), Lock::ReadOnly);
        assert_eq!(locks.of("https://new.example"), Lock::ReadOnly);
        locks.set(HOME, Lock::ReadOnly).unwrap();
        assert_eq!(locks.of(HOME), Lock::ReadOnly);
    }

    #[test]
    fn a_lock_that_cannot_be_saved_does_not_change() {
        let place = Place::new("unsaved");
        // A folder in the place of the file.
        std::fs::create_dir_all(place.file()).unwrap();
        let locks = place.locks();
        assert!(locks.set(HOME, Lock::Open).is_err());
        assert_eq!(locks.of(HOME), Lock::ReadOnly);
        assert!(Locks::new(None).set(HOME, Lock::ReadOnly).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_another_program_uses_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;

        let place = Place::new("in-use");
        place.locks().set(WORK, Lock::ReadOnly).unwrap();
        let exclusive = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(place.file())
            .unwrap();
        let locks = place.locks();
        // Nothing changes meanwhile, but nobody knows that it is locked.
        assert_eq!(locks.of(HOME), Lock::ReadOnly);
        assert_eq!(locks.if_known(HOME), None);
        assert!(locks.set(HOME, Lock::ReadOnly).is_err());
        drop(exclusive);
        let locks = place.locks();
        assert_eq!(locks.if_known(HOME), Some(Lock::Open));
        assert_eq!(locks.if_known(WORK), Some(Lock::ReadOnly));
    }

    #[test]
    fn an_address_can_be_written_in_several_ways() {
        for same in [
            "https://Work.example/",
            "HTTPS://work.example:443",
            " https://work.example ",
        ] {
            assert!(is_same_server(WORK, same), "{same}");
        }
        for other in [
            "http://work.example",
            "https://work.example:6443",
            "https://work.example/k8s/clusters/a",
        ] {
            assert!(!is_same_server(WORK, other), "{other}");
        }
        // The path can depend on upper and lower case.
        assert!(!is_same_server("https://a/B", "https://a/b"));
    }
}
