use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use tutti_plugin_db::{AttemptId, Change, Contents, Database, FileRecord, Timestamp};

use super::dir::SentinelDir;
use super::files::{self, Part};
use super::pending::{Claim, Pending};
use crate::{
    Attempt, ChildResult, DescribeError, Exit, Policy, ProbeResult, Record, WireError, frame,
};

/// A file with no lock beside it is deleted once it is this many seconds older than `now`: younger, it may belong to
/// an attempt that has not spawned its child yet, or to a child between making its lock and publishing it.
const ORPHAN_AGE_SECS: i64 = 60 * 60;

/// What [`recover`] found of the attempts earlier runs left behind.
#[must_use = "a Pending that is dropped leaves its sentinel for the next recovery; commit each one"]
#[derive(Debug)]
pub struct Recovered {
    /// The attempts whose holder is gone, oldest first, each holding its lock until it is
    /// [committed](Pending::commit).
    pub pending: Vec<Pending>,
    /// What could not be read: reported, kept, and never blamed on the plugin.
    pub unreadable: Vec<Unreadable>,
}

/// A sentinel that could not be read, and why. It is kept on disk until the app calls
/// [`SentinelDir::remove_unreadable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    /// The attempt; `None` for the directory itself.
    pub id: Option<AttemptId>,
    /// What could not be read.
    pub kind: UnreadableKind,
}

/// What of a sentinel could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnreadableKind {
    /// The sentinel directory could not be listed; the text is the OS's.
    Directory(String),
    /// The lock could not be tested (the OS refused, say); the text is the OS's.
    Lock(String),
    /// The `.input` is not a frame of this build: without the fingerprint nothing can be said of the attempt.
    Input(WireError),
    /// The `.state` holds no phase.
    State,
    /// Another file could not be read; the text names it and says why.
    Io(String),
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.id {
            Some(id) => write!(f, "attempt {id}: {}", self.kind),
            None => write!(f, "the sentinel directory: {}", self.kind),
        }
    }
}

impl Error for Unreadable {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.kind)
    }
}

impl fmt::Display for UnreadableKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnreadableKind::Directory(why) => write!(f, "it could not be listed: {why}"),
            UnreadableKind::Lock(why) => write!(f, "its lock could not be tested: {why}"),
            UnreadableKind::Input(error) => write!(f, "its input is unreadable: {error}"),
            UnreadableKind::State => f.write_str("its state holds no phase"),
            UnreadableKind::Io(why) => f.write_str(why),
        }
    }
}

impl Error for UnreadableKind {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            UnreadableKind::Input(error) => Some(error),
            _ => None,
        }
    }
}

/// Reads what earlier runs left in the directory: one [`Pending`] for each attempt whose holder is gone.
///
/// - A lock that is still held (another instance, or a child still unwinding) is skipped.
/// - A lock that is free belongs to a stale attempt: its result, phase and `.cancel` marker are read into a
///   [`ProbeResult`] (a missing process is [`Exit::Unknown`]) and [`ProbeResult::outcome`] makes the row. The lock
///   stays held in the [`Pending`] until it is committed, so two instances never adopt one attempt.
/// - Several stale attempts at one file fold in the order they started, each against the row the one before made.
///   A `retry_alone` of an attempt found here is not acted on: the next scan's [`scan_jobs`](crate::scan_jobs) sees the
///   suspect row and plans it.
/// - What cannot be read is in [`Recovered::unreadable`], kept, and blames nobody.
/// - A file with no lock beside it that is more than an hour older than `now` is deleted; a younger one may belong to
///   an attempt that is only starting. A file whose name is not an attempt's is never touched.
///
/// It does file-system work: run it on a thread of the app's own. `db` is what the app has applied so far.
///
/// ```
/// use tutti_plugin_db::Database;
/// use tutti_plugin_scan::{Policy, SentinelDir, now, recover};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let folder = tempfile::tempdir()?;
/// # let app_state = folder.path();
/// let dir = SentinelDir::open(app_state.join("sentinel"))?;
/// let mut db = Database::new();
/// let recovered = recover(&dir, now(), &db, &Policy::default());
/// for pending in recovered.pending {
///     // Apply the row, save the database, and only then commit.
///     pending.commit(|outcome| {
///         if let Ok(record) = &outcome.result {
///             db.apply(record.change.clone())?;
///         }
///         Ok::<(), tutti_plugin_db::InvalidRecord>(())
///     })?;
/// }
/// for unreadable in &recovered.unreadable {
///     eprintln!("{unreadable}");
/// }
/// // A directory no run has used has nothing to recover.
/// assert!(db.is_empty());
/// # Ok(())
/// # }
/// ```
pub fn recover(dir: &SentinelDir, now: Timestamp, db: &Database, policy: &Policy) -> Recovered {
    let mut unreadable = Vec::new();
    let locked = match tidy(dir, now) {
        Ok(locked) => locked,
        Err(error) => {
            unreadable.push(Unreadable {
                id: None,
                kind: UnreadableKind::Directory(error.to_string()),
            });
            BTreeSet::new()
        }
    };
    let mut stale = Vec::new();
    for id in locked {
        match claim(dir, id) {
            Ok(Some(claimed)) => stale.push(claimed),
            Ok(None) => {}
            Err(kind) => unreadable.push(Unreadable { id: Some(id), kind }),
        }
    }
    stale.sort_by_key(|claimed| (claimed.probe.attempt.started, claimed.probe.attempt.id));

    // The row each file has after the attempts folded so far: the app applies them in this order.
    let mut rows: BTreeMap<PathBuf, FileRecord> = BTreeMap::new();
    let pending = stale
        .into_iter()
        .map(|claimed| {
            let path = claimed.probe.attempt.file.path.clone();
            let pending = claimed.pending(rows.get(&path).or_else(|| db.get(&path)), policy);
            if let Ok(Record {
                change: Change::Put(row),
                ..
            }) = &pending.result
            {
                rows.insert(path, row.clone());
            }
            pending
        })
        .collect();
    Recovered {
        pending,
        unreadable,
    }
}

/// Deletes the orphans and returns the attempts that have a lock file.
fn tidy(dir: &SentinelDir, now: Timestamp) -> io::Result<BTreeSet<AttemptId>> {
    let mut attempts = BTreeMap::new();
    let mut locked = BTreeSet::new();
    for (path, modified) in regular_files(dir.path())? {
        let named = path.file_name().and_then(|name| name.to_str());
        if let Some((id, part, _)) = named.and_then(files::parse_name) {
            if part == Part::Lock {
                locked.insert(id);
            }
            attempts.insert(path, (id, modified));
        }
    }
    let orphans = attempts
        .into_iter()
        .filter(|(_, (id, _))| !locked.contains(id))
        .map(|(path, (_, modified))| (path, modified));
    // The folder a lock is made in is ours alone: what is left in it is from a process that died there.
    let staged = regular_files(&dir.tmp()).unwrap_or_default().into_iter();
    for (path, modified) in orphans.chain(staged) {
        if modified.is_some_and(|modified| older_than_an_hour(modified, now))
            && let Err(error) = fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "an orphaned sentinel file was not deleted");
        }
    }
    Ok(locked)
}

fn older_than_an_hour(modified: Timestamp, now: Timestamp) -> bool {
    let cutoff = Timestamp {
        secs: now.secs.saturating_sub(ORPHAN_AGE_SECS),
        nanos: now.nanos,
    };
    modified < cutoff
}

/// The regular files of `dir` with their modification times (`None` where the OS cannot say).
fn regular_files(dir: &Path) -> io::Result<Vec<(PathBuf, Option<Timestamp>)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // An entry that vanishes or cannot be read while we list is skipped: it is somebody else's now.
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_file() {
            let modified = metadata.modified().ok().map(Timestamp::from);
            files.push((entry.path(), modified));
        }
    }
    Ok(files)
}

/// Whether a refused open of a lock means its holder lives or is deleting it, and so is nothing to report: the file is
/// gone, or, on Windows, it is delete-pending (its holder deleted it and still has it open: access denied) or held
/// through a sharing or lock violation. On another OS a refusal is a lock that cannot be read.
fn is_held_or_going(error: &io::Error, windows: bool) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || windows
            && (error.kind() == io::ErrorKind::PermissionDenied || files::is_transient(error))
}

/// An attempt whose process has ended, read from its files, and the attempt's lock where this reader could take it.
///
/// Take it from [`SentinelDir::claim`]. [`pending`](Claimed::pending) decides what the attempt came to and holds the
/// lock until the app commits it.
#[derive(Debug)]
pub struct Claimed {
    /// What the files and the caller's own watching say of the attempt.
    pub probe: ProbeResult,
    /// The held lock; `None` where another holder has it (a process that inherited it, a second instance's recovery)
    /// or the process never published one.
    claim: Option<Claim>,
}

impl Claimed {
    /// Decides what the attempt came to, given the row the file had before it, and wraps it in the [`Pending`] that
    /// keeps the lock until it is committed. Without the lock the files are not the reader's to delete: the
    /// [`Pending`] has no sentinel, and a later [`recover`] finishes the job.
    pub fn pending(self, previous: Option<&FileRecord>, policy: &Policy) -> Pending {
        let outcome = self.probe.outcome(previous, policy);
        match self.claim {
            Some(claim) => Pending::new(outcome, claim),
            None => Pending::without_sentinel(outcome),
        }
    }
}

/// Takes the lock of an attempt, if its holder is gone, and reads its input and files: `Ok(None)` for one to leave
/// alone (its holder lives, or it was deleted but for its lock).
fn claim(dir: &SentinelDir, id: AttemptId) -> Result<Option<Claimed>, UnreadableKind> {
    let Some(lock) = lock_of(dir, id)? else {
        return Ok(None);
    };
    let claim = Claim {
        dir: dir.clone(),
        id,
        lock,
    };
    let attempt = match fs::read(dir.part(id, Part::Input)) {
        Ok(bytes) => frame::decode::<Attempt>(&bytes).map_err(UnreadableKind::Input)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A deletion that a crash cut short: the files before the input are gone, so the attempt was saved.
            if let Err(error) = files::remove_all(dir.path(), id) {
                tracing::warn!(attempt = %id, %error, "a sentinel's files were not all deleted");
            }
            return Ok(None);
        }
        Err(error) => return Err(io_error(id, Part::Input, error)),
    };
    let exit = match dir.part(id, Part::Cancel).try_exists() {
        Ok(true) => Exit::Cancelled,
        Ok(false) => Exit::Unknown,
        Err(error) => return Err(io_error(id, Part::Cancel, error)),
    };
    let probe = read_files(dir, attempt, exit)?;
    Ok(Some(Claimed {
        probe,
        claim: Some(claim),
    }))
}

/// What the files of `attempt` hold after its process ended as `exit` says, with the attempt's lock where it can be
/// taken.
pub(super) fn claim_with_exit(
    dir: &SentinelDir,
    attempt: &Attempt,
    exit: Exit,
) -> Result<Claimed, UnreadableKind> {
    let id = attempt.id;
    let claim = lock_of(dir, id)?.map(|lock| Claim {
        dir: dir.clone(),
        id,
        lock,
    });
    let probe = read_files(dir, attempt.clone(), exit)?;
    Ok(Claimed { probe, claim })
}

fn io_error(id: AttemptId, part: Part, error: io::Error) -> UnreadableKind {
    UnreadableKind::Io(format!("{}: {error}", files::file_name(id, part)))
}

/// Locks the attempt's `.lock`: `None` when it is held, gone, or being deleted.
fn lock_of(dir: &SentinelDir, id: AttemptId) -> Result<Option<File>, UnreadableKind> {
    let lock = match files::retrying(|| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.part(id, Part::Lock))
    }) {
        Ok(lock) => lock,
        Err(error) if is_held_or_going(&error, cfg!(windows)) => return Ok(None),
        Err(error) => return Err(UnreadableKind::Lock(error.to_string())),
    };
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(UnreadableKind::Lock(error.to_string())),
    }
}

/// The result and the phase of an attempt, read from its files.
fn read_files(
    dir: &SentinelDir,
    attempt: Attempt,
    exit: Exit,
) -> Result<ProbeResult, UnreadableKind> {
    let id = attempt.id;
    let child_result = match fs::read(dir.part(id, Part::Result)) {
        Ok(bytes) => match frame::decode::<Result<Contents, DescribeError>>(&bytes) {
            Ok(Ok(contents)) => ChildResult::Described(contents),
            Ok(Err(failure)) => ChildResult::Failed(failure),
            Err(error) => ChildResult::Unreadable(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => ChildResult::Missing,
        Err(error) => return Err(io_error(id, Part::Result, error)),
    };
    let phase = match fs::read(dir.part(id, Part::State)) {
        Ok(bytes) => match bytes.as_slice() {
            [byte] => Some(files::phase_from_byte(*byte).ok_or(UnreadableKind::State)?),
            _ => return Err(UnreadableKind::State),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(io_error(id, Part::State, error)),
    };
    Ok(ProbeResult {
        attempt,
        child_result,
        phase,
        exit,
    })
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::is_held_or_going;

    #[test]
    fn a_lock_that_is_gone_is_skipped_on_every_os() {
        for windows in [false, true] {
            assert!(is_held_or_going(
                &io::Error::from(io::ErrorKind::NotFound),
                windows
            ));
        }
    }

    #[test]
    fn a_delete_pending_lock_is_skipped_on_windows_and_unreadable_elsewhere() {
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(is_held_or_going(&denied, true));
        assert!(!is_held_or_going(&denied, false));
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
        for code in [5, 32, 33] {
            let error = io::Error::from_raw_os_error(code);
            assert!(is_held_or_going(&error, true), "{code}");
            assert!(!is_held_or_going(&error, false), "{code}");
        }
    }

    #[test]
    fn any_other_refusal_is_an_unreadable_lock() {
        for windows in [false, true] {
            assert!(!is_held_or_going(
                &io::Error::other("disk on fire"),
                windows
            ));
            assert!(!is_held_or_going(
                &io::Error::from_raw_os_error(87),
                windows
            ));
        }
    }
}
