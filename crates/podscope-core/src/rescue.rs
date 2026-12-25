//! Starts the other interface when one does not come up.
//!
//! From its start until it has drawn something, a front end has a note in a
//! folder beside the settings. It is locked for as long as its process runs, so
//! the next start can tell what became of it:
//!
//! - It is locked: that front end is still starting, or stuck if it takes too
//!   long.
//! - It names a reason: that front end did not come up.
//! - It names none: the process was ended from outside, or it crashed. The user
//!   may have ended it, so once this version of the front end has come up, this
//!   counts only when it happens twice in a row.
//!
//! A note about a front end that did not come up stays until that one is tried
//! again, which the user asks for, or a new version does.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::settings::{self, Interface};
use crate::updates::VERSION;

/// How long a front end may take to draw something.
const PATIENCE: Duration = Duration::from_secs(30);

/// How many starts in a row have to end without a reason to count as one, for a
/// front end that has come up before.
const TOO_MANY: u64 = 2;

// ---------------------------------------------------------- the decision ---

/// What became of a start that has not drawn anything.
#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Its process still runs.
    Running,
    /// It ended for no known reason, as did this many in a row.
    Ended(u64),
    Failed(String),
}

/// An earlier start that left its note.
#[derive(Clone, Debug, PartialEq)]
struct Past {
    interface: Interface,
    /// How long ago it was.
    age: Duration,
    state: State,
    /// This front end has come up before, in this version.
    has_drawn: bool,
}

impl Past {
    /// Why this front end did not come up, if that is so.
    fn problem(&self) -> Option<String> {
        match &self.state {
            State::Failed(why) => Some(why.clone()),
            State::Running if self.age >= PATIENCE => Some(format!(
                "It showed nothing for {} seconds.",
                PATIENCE.as_secs()
            )),
            State::Ended(times) if *times >= TOO_MANY => {
                Some(format!("It ended {times} times before it showed anything."))
            }
            State::Ended(_) if !self.has_drawn => {
                Some("It ended before it showed anything.".to_string())
            }
            State::Running | State::Ended(_) => None,
        }
    }
}

/// What to start, and what to tell if that is not what was wanted.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub interface: Interface,
    pub rescued: Option<String>,
}

/// The user gets the interface that is `wanted` unless it did not come up the
/// last time. One that is asked for by hand is always tried.
fn choose(wanted: Interface, is_by_hand: bool, past: &[Past]) -> Choice {
    // The latest start of an interface says how it is.
    let problem = |interface| {
        let of_it = past.iter().filter(|past| past.interface == interface);
        let bad = of_it.filter_map(|past| Some((past.age, past.problem()?)));
        bad.min_by_key(|(age, _)| *age)
    };
    let rescued = problem(wanted).filter(|_| !is_by_hand);
    let rescued = rescued.filter(|(age, _)| {
        // If neither came up, they take turns.
        problem(wanted.other()).is_none_or(|(other, _)| other > *age)
    });
    match rescued {
        Some((_, why)) => Choice {
            interface: wanted.other(),
            rescued: Some(explain(wanted, &why)),
        },
        None => Choice {
            interface: wanted,
            rescued: None,
        },
    }
}

fn explain(failed: Interface, why: &str) -> String {
    let name = |interface| match interface {
        Interface::Web => "web view",
        Interface::Native => "native interface",
    };
    let (failed, shown) = (name(failed), name(failed.other()));
    format!("The {failed} did not start, so this is the {shown}. To try it again, choose Restart now in the About window. What went wrong: {why}")
}

// ------------------------------------------------------------- the notes ---

/// The note about a start of this process.
struct Note {
    path: PathBuf,
    file: File,
    interface: Interface,
    /// How many starts right before this one ended for no known reason.
    ended: u64,
    is_failed: bool,
    /// Whether the file says why it failed.
    is_saved: bool,
}

impl Note {
    fn new(folder: &Path, interface: Interface, ended: u64) -> std::io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_secs();
        // What another process needs to know while the file is locked.
        let name = format!("{}-{now}-{}.json", interface.name(), std::process::id());
        let path = folder.join(name);
        let file = File::create(&path)?;
        let mut note = Self {
            path,
            file,
            interface,
            ended,
            is_failed: false,
            is_saved: false,
        };
        let written = note.file.lock().and_then(|()| note.write(None));
        if let Err(error) = written {
            // Nobody could tell what became of this start.
            note.remove();
            return Err(error);
        }
        Ok(note)
    }

    fn write(&mut self, failed: Option<&str>) -> std::io::Result<()> {
        let text = json!({ "version": VERSION, "ended": self.ended, "failed": failed });
        self.file.set_len(0)?;
        self.file.rewind()?;
        self.file.write_all(text.to_string().as_bytes())
    }

    /// The first reason is the one that counts.
    fn fail(&mut self, why: &str) {
        if !self.is_failed {
            self.is_failed = true;
            // Without the reason it still says that the start did not work.
            self.is_saved = self.write(Some(why)).is_ok();
        }
    }

    /// Closes and unlocks the file. Returns whether it says why this failed.
    fn hand_over(self) -> bool {
        self.is_failed && self.is_saved
    }

    /// Remembers that this front end works.
    fn drawn(self) {
        if let Some(folder) = self.path.parent() {
            // Without it, the next problem only counts sooner.
            if !has_drawn(folder, self.interface) {
                let _ = std::fs::write(proof(folder, self.interface), VERSION);
            }
        }
        self.remove();
    }

    fn remove(self) {
        // Still locked, so that no other start takes it for one that ended.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Says which version of a front end has come up.
fn proof(folder: &Path, interface: Interface) -> PathBuf {
    folder.join(format!("drawn-{}", interface.name()))
}

fn has_drawn(folder: &Path, interface: Interface) -> bool {
    let version = std::fs::read_to_string(proof(folder, interface));
    version.is_ok_and(|version| version == VERSION)
}

/// The notes in `folder`. Those of another version are thrown away: it may well
/// come up.
fn read(folder: &Path) -> Vec<(PathBuf, Past)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files.filter_map(|file| read_one(file.path())).collect()
}

fn read_one(path: PathBuf) -> Option<(PathBuf, Past)> {
    let mut parts = path.file_stem()?.to_str()?.split('-');
    let interface = Interface::from_name(parts.next()?)?;
    let start = UNIX_EPOCH + Duration::from_secs(parts.next()?.parse().ok()?);
    // The clock may have been set back.
    let age = SystemTime::now().duration_since(start).unwrap_or_default();
    let state = match ended_state(&path) {
        Ok(Some(state)) => state,
        Ok(None) => State::Running,
        Err(OtherVersion) => {
            let _ = std::fs::remove_file(&path);
            return None;
        }
    };
    let past = Past {
        interface,
        age,
        state,
        has_drawn: has_drawn(path.parent()?, interface),
    };
    Some((path, past))
}

struct OtherVersion;

/// What the note says about a process that ended. `None` if it still runs.
fn ended_state(path: &Path) -> Result<Option<State>, OtherVersion> {
    // It can be gone by now, which means that it has drawn something.
    let Ok(mut file) = OpenOptions::new().read(true).open(path) else {
        return Ok(None);
    };
    // Others that start now may read it too.
    if let Err(TryLockError::WouldBlock) = file.try_lock_shared() {
        return Ok(None);
    }
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let note: Value = serde_json::from_str(&text).unwrap_or_default();
    // Without a version it was not written to its end.
    if note["version"].as_str().is_some_and(|v| v != VERSION) {
        return Err(OtherVersion);
    }
    Ok(Some(match note["failed"].as_str() {
        Some(why) => State::Failed(why.to_string()),
        None => State::Ended(note["ended"].as_u64().unwrap_or_default() + 1),
    }))
}

/// Decides what to start and leaves a note about it.
fn begin_in(folder: &Path, wanted: Interface, is_by_hand: bool) -> (Choice, Option<Note>) {
    let notes = read(folder);
    let past: Vec<_> = notes.iter().map(|(_, past)| past.clone()).collect();
    let choice = choose(wanted, is_by_hand, &past);
    // This start takes the place of the ones before it.
    let ended = notes.iter().filter_map(|(path, past)| {
        if past.interface != choice.interface || past.state == State::Running {
            return None;
        }
        let _ = std::fs::remove_file(path);
        match past.state {
            State::Ended(times) => Some(times),
            State::Running | State::Failed(_) => None,
        }
    });
    // Several can have been ended at once.
    let ended = ended.max().unwrap_or_default();
    let note = Note::new(folder, choice.interface, ended);
    (choice, note.ok())
}

/// Removes what is known against `interface`.
fn forget_in(folder: &Path, interface: Interface) {
    for (path, past) in read(folder) {
        if past.interface == interface && past.state != State::Running {
            let _ = std::fs::remove_file(path);
        }
    }
}

// ---------------------------------------------------------- this process ---

/// The note about this start, until something is drawn.
static NOTE: Mutex<Option<Note>> = Mutex::new(None);

fn note() -> MutexGuard<'static, Option<Note>> {
    NOTE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Decides which interface to start. Whoever calls this starts it at once, and
/// it calls [`drawn`].
pub fn begin(wanted: Interface, is_by_hand: bool) -> Choice {
    let Some(folder) = settings::starts_dir() else {
        return Choice {
            interface: wanted,
            rescued: None,
        };
    };
    let (choice, own) = begin_in(&folder, wanted, is_by_hand);
    *note() = own;
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // What crashes in the background does not keep the window from opening.
        if std::thread::current().name() == Some("main") {
            let why = info.payload_as_str().unwrap_or("It crashed.");
            failed(why);
        }
        before(info);
    }));
    std::thread::spawn(|| {
        std::thread::sleep(PATIENCE);
        // Counts only if it is ended before it draws after all.
        failed(&format!(
            "It showed nothing for {} seconds.",
            PATIENCE.as_secs()
        ));
    });
    choice
}

/// The front end has come up: something is to be seen.
pub fn drawn() {
    if let Some(note) = note().take() {
        note.drawn();
    }
}

/// The window was closed in the regular way. The user can do that before there
/// is anything in it, or because nothing comes.
pub fn closed() {
    let mut own = note();
    if own.as_ref().is_some_and(|note| !note.is_failed) {
        if let Some(note) = own.take() {
            note.remove();
        }
    }
}

/// The front end cannot come up.
pub fn failed(why: &str) {
    if let Some(note) = note().as_mut() {
        note.fail(why);
    }
}

/// Whether the front end did not come up.
pub fn has_failed() -> bool {
    note().as_ref().is_some_and(|note| note.is_failed)
}

/// Lets the next start read why this one did not work, although this process
/// has not ended. Returns whether there is something to read: without it, the
/// next start would fail in the same way.
pub fn hand_over() -> bool {
    note().take().is_some_and(Note::hand_over)
}

/// The user wants `interface`, whatever happened to it before.
pub fn forget(interface: Interface) {
    if let Some(folder) = settings::starts_dir() {
        forget_in(&folder, interface);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Interface::{Native, Web};

    fn past(interface: Interface, seconds: u64, state: State) -> Past {
        Past {
            interface,
            age: Duration::from_secs(seconds),
            state,
            has_drawn: true,
        }
    }

    fn failed(interface: Interface, seconds: u64) -> Past {
        past(interface, seconds, State::Failed("No graphics.".into()))
    }

    /// What is started when `Native` is wanted, and whether that is a rescue.
    fn start(past: &[Past]) -> (Interface, bool) {
        let choice = choose(Native, false, past);
        (choice.interface, choice.rescued.is_some())
    }

    #[test]
    fn a_front_end_that_did_not_come_up_is_replaced_and_the_user_told_why() {
        assert_eq!(start(&[]), (Native, false));
        assert_eq!(start(&[failed(Web, 5)]), (Native, false));
        let choice = choose(Native, false, &[failed(Native, 5)]);
        assert_eq!(choice.interface, Web);
        let text = choice.rescued.unwrap();
        assert!(text.contains("native interface did not start") && text.contains("No graphics."));

        let choice = choose(Web, false, &[failed(Web, 5)]);
        assert_eq!(choice.interface, Native);
        assert!(choice.rescued.unwrap().contains("web view did not start"));
    }

    #[test]
    fn what_is_asked_for_by_hand_is_tried() {
        let choice = choose(Native, true, &[failed(Native, 5)]);
        assert_eq!((choice.interface, choice.rescued), (Native, None));
    }

    #[test]
    fn a_second_window_waits_for_the_first_one_only_so_long() {
        assert_eq!(start(&[past(Native, 3, State::Running)]), (Native, false));
        assert_eq!(start(&[past(Native, 40, State::Running)]), (Web, true));
    }

    #[test]
    fn a_start_that_was_cut_off_once_is_not_a_failure() {
        assert_eq!(start(&[past(Native, 3, State::Ended(1))]), (Native, false));
        assert_eq!(start(&[past(Native, 3, State::Ended(2))]), (Web, true));
        // Two windows that were ended together.
        let both = [3, 4].map(|age| past(Native, age, State::Ended(1)));
        assert_eq!(start(&both), (Native, false));
        // One that never came up may never do.
        let mut first = past(Native, 3, State::Ended(1));
        first.has_drawn = false;
        assert_eq!(start(&[first]), (Web, true));
    }

    #[test]
    fn if_neither_comes_up_they_take_turns() {
        assert_eq!(start(&[failed(Native, 5), failed(Web, 60)]), (Web, true));
        assert_eq!(
            start(&[failed(Native, 60), failed(Web, 5)]),
            (Native, false)
        );
    }

    /// A folder for notes, which is gone after the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("podscope-starts-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }

        fn begin(&self, wanted: Interface) -> (Choice, Note) {
            let (choice, note) = begin_in(&self.0, wanted, false);
            (choice, note.unwrap())
        }

        fn states(&self) -> Vec<(Interface, State)> {
            let notes = read(&self.0).into_iter();
            notes.map(|(_, p)| (p.interface, p.state)).collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_note_tells_what_became_of_its_process() {
        let folder = Folder::new("states");
        let (_, note) = folder.begin(Native);
        assert_eq!(folder.states(), [(Native, State::Running)]);
        note.drawn();
        assert!(folder.states().is_empty());

        // Dropping it is what the end of the process does.
        drop(folder.begin(Native));
        assert_eq!(folder.states(), [(Native, State::Ended(1))]);

        let (_, mut note) = folder.begin(Native);
        note.fail("No graphics.");
        note.fail("Something that came of it.");
        drop(note);
        let state = State::Failed("No graphics.".into());
        assert_eq!(folder.states(), [(Native, state)]);
    }

    #[test]
    fn a_front_end_has_to_come_up_once_before_it_gets_a_second_chance() {
        let folder = Folder::new("proof");
        // A crash without a word.
        drop(folder.begin(Native));
        let (choice, note) = folder.begin(Native);
        assert_eq!(choice.interface, Web);
        note.drawn();
        forget_in(&folder.0, Native);
        folder.begin(Native).1.drawn();
        assert!(folder.states().is_empty());
        drop(folder.begin(Native));
        assert_eq!(folder.begin(Native).0.interface, Native);
    }

    #[test]
    fn a_failed_start_hands_over_to_the_other_front_end_while_it_still_runs() {
        let folder = Folder::new("hand-over");
        let (_, note) = folder.begin(Native);
        assert!(!note.hand_over(), "the next one would fail in the same way");
        let (_, mut note) = folder.begin(Native);
        note.fail("No graphics.");
        assert!(note.hand_over());
        assert_eq!(folder.begin(Native).0.interface, Web);
    }

    #[test]
    fn a_failure_is_remembered_until_that_front_end_is_tried_again() {
        let folder = Folder::new("failure");
        let (_, mut note) = folder.begin(Native);
        note.fail("No graphics.");
        drop(note);
        for _ in 0..2 {
            let (choice, note) = folder.begin(Native);
            assert_eq!(choice.interface, Web);
            note.remove();
        }
        forget_in(&folder.0, Web);
        assert_eq!(folder.begin(Native).0.interface, Web);
        forget_in(&folder.0, Native);
        assert_eq!(folder.begin(Native).0.interface, Native);
    }

    #[test]
    fn ended_starts_add_up_until_one_comes_up() {
        let folder = Folder::new("ended");
        folder.begin(Native).1.drawn();
        drop(folder.begin(Native));
        let (choice, note) = folder.begin(Native);
        assert_eq!(choice.interface, Native);
        note.remove();
        for _ in 0..2 {
            let (choice, note) = folder.begin(Native);
            assert_eq!(choice.interface, Native);
            drop(note);
        }
        assert_eq!(folder.begin(Native).0.interface, Web);
    }

    #[test]
    fn a_new_version_starts_afresh_and_half_a_note_counts_as_ended() {
        let folder = Folder::new("version");
        std::fs::create_dir_all(&folder.0).unwrap();
        let old = r#"{"version":"0.0.0","ended":5,"failed":"No graphics."}"#;
        std::fs::write(folder.0.join("native-1000-1.json"), old).unwrap();
        std::fs::write(folder.0.join("something else.txt"), "").unwrap();
        assert!(folder.states().is_empty());
        std::fs::write(folder.0.join("native-1000-2.json"), "").unwrap();
        assert_eq!(folder.states(), [(Native, State::Ended(1))]);
    }

    // The tests of this program must not leave notes or read those of the user.
    #[test]
    fn without_a_note_nothing_happens() {
        drawn();
        closed();
        super::failed("No graphics.");
        assert!(note().is_none());
    }
}
