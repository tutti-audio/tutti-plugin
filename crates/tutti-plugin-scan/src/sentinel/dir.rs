use std::collections::hash_map::RandomState;
use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use tutti_plugin_db::{AttemptId, Timestamp};
use tutti_rt_lock::Mutex;

use super::files::{self, Part};
use super::frame;
use super::holder::{Sentinel, SharedState};
use super::pending::Claim;
use super::recover::{self, Unreadable, UnreadableKind};
use crate::{Attempt, Evidence, Exit, ExitStatus, Task};

/// The directory the sentinel's files live in: a value that exists only where file locks work.
///
/// Cloning it copies the path.
#[derive(Clone, Debug)]
pub(crate) struct SentinelDir {
    path: PathBuf,
}

/// Why a [`SentinelDir`] could not be opened.
#[derive(Debug)]
#[non_exhaustive]
pub(crate) enum OpenError {
    /// The directory could not be made or used.
    Io(io::Error),
    /// Locks on a file there do not conflict between two handles, or are refused: a network file system, say, where
    /// a lock may be a no-op. A crash record that cannot tell a live holder from a dead one would blame a live probe.
    LockUnsupported,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::Io(_) => f.write_str("the sentinel directory could not be used"),
            OpenError::LockUnsupported => f.write_str(
                "file locks do not work in the sentinel directory (a network file system?)",
            ),
        }
    }
}

impl Error for OpenError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            OpenError::Io(error) => Some(error),
            OpenError::LockUnsupported => None,
        }
    }
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        OpenError::Io(error)
    }
}

impl SentinelDir {
    /// Opens `path`, making it and its `tmp` folder if they are missing.
    ///
    /// It proves the file system locks files: it locks a scratch file through one handle and must be refused
    /// through a second, so a `SentinelDir` exists only where a live holder can be told from a dead one. It also
    /// proves that files can be hard linked, which is how a lock is published.
    ///
    /// # Errors
    ///
    /// [`OpenError::Io`] when the directory cannot be made or written, [`OpenError::LockUnsupported`] when it cannot
    /// lock.
    pub(crate) fn open(path: impl Into<PathBuf>) -> Result<SentinelDir, OpenError> {
        let dir = SentinelDir { path: path.into() };
        fs::create_dir_all(dir.tmp())?;
        dir.prove_locks()?;
        Ok(dir)
    }

    /// The directory's path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The folder a lock is made and locked in before it is published.
    pub(super) fn tmp(&self) -> PathBuf {
        self.path.join("tmp")
    }

    pub(super) fn part(&self, id: AttemptId, part: Part) -> PathBuf {
        files::path_in(&self.path, id, part)
    }

    fn prove_locks(&self) -> Result<(), OpenError> {
        let scratch = self.tmp().join(format!("{}.probe", random_id()));
        let first = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&scratch)?;
        let second = OpenOptions::new().read(true).write(true).open(&scratch);
        let proven = second.map_err(OpenError::from).and_then(|second| {
            match (first.try_lock(), second.try_lock()) {
                (Ok(()), Err(TryLockError::WouldBlock)) => Ok(()),
                _ => Err(OpenError::LockUnsupported),
            }
        });
        drop(first);
        // A lock is published by linking it in, which a file system without hard links refuses.
        let linked = proven.and_then(|()| {
            let link = scratch.with_extension("link");
            fs::hard_link(&scratch, &link)?;
            Ok(fs::remove_file(&link)?)
        });
        fs::remove_file(&scratch)?;
        linked
    }

    /// Picks an id and writes the [`Attempt`] to `<id>.input`, which must not exist yet: that is the check that two
    /// attempts never share an id.
    ///
    /// The party that picks the id (the parent, or the app that describes in-process) calls this, before anything
    /// runs plugin code. The child reads it back with [`read_attempt`](SentinelDir::read_attempt), so a command line
    /// cannot disagree with the record.
    ///
    /// # Errors
    ///
    /// The file could not be written, or the file's path is not UTF-8 text.
    pub(crate) fn new_attempt(
        &self,
        task: Task,
        started: Timestamp,
        alone: bool,
        limit: Duration,
    ) -> io::Result<Attempt> {
        loop {
            let attempt = Attempt {
                id: random_id(),
                task: task.clone(),
                started,
                alone,
                limit,
            };
            let frame = frame::encode(&attempt)?;
            let path = self.part(attempt.id, Part::Input);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut input) => {
                    // Written in place: nothing reads an input before `new_attempt` returns.
                    // The directory is synced by the `loading` state, before any plugin code runs.
                    let written = input.write_all(&frame).and_then(|()| input.sync_all());
                    if let Err(error) = written {
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                    return Ok(attempt);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Reads back the attempt `new_attempt` wrote.
    ///
    /// # Errors
    ///
    /// The file is missing or unreadable; a frame that does not decode is [`io::ErrorKind::InvalidData`] with the
    /// [`FrameError`](crate::FrameError) as its source.
    pub(crate) fn read_attempt(&self, id: AttemptId) -> io::Result<Attempt> {
        let bytes = fs::read(self.part(id, Part::Input))?;
        let attempt: Attempt = frame::decode(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if attempt.id == id {
            Ok(attempt)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the input of {id} is the attempt {}", attempt.id),
            ))
        }
    }

    /// Takes the lock of `attempt` and publishes it: the lock file is made and locked in `tmp/`, then linked into
    /// the directory (a link refuses a name that exists, where a rename would replace the other holder's lock), so a
    /// `.lock` that can be seen is always locked.
    ///
    /// The holder keeps the [`Sentinel`] until it ends. Dropping it releases the lock and leaves the files.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::AlreadyExists`] when the attempt's lock is published already, or any error of making,
    /// locking or linking the file.
    pub(crate) fn lock(&self, attempt: &Attempt) -> io::Result<Sentinel> {
        let id = attempt.id;
        let published = self.part(id, Part::Lock);
        let staged = self.tmp().join(files::file_name(id, Part::Lock));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&staged)?;
        let published_lock = lock
            .try_lock()
            .map_err(io::Error::from)
            .and_then(|()| fs::hard_link(&staged, &published));
        // Linked or not, the staged name goes: the lock's handle is the file.
        let _ = fs::remove_file(&staged);
        if let Err(error) = published_lock {
            drop(lock);
            return Err(error);
        }
        Ok(Sentinel::new(
            Arc::new(SharedState {
                dir: self.clone(),
                id,
                phase: Mutex::new(None),
            }),
            lock,
        ))
    }

    /// Reads what an attempt's process left, once the process ended as `exit` says: for the parent that watched it.
    ///
    /// The attempt's lock is taken before any file is read, so a second instance's [`recover`](crate::recover)
    /// cannot adopt and delete an attempt this reader has not read yet. Where the lock cannot be had (a process that
    /// inherited it still lives, or another instance holds it) the files are read all the same and the
    /// returned [`Claim`] is `None`: the result decided from it has no sentinel to delete.
    ///
    /// Two bounds on what a read without the lock promises. A second instance's recovery that deleted `.result` but
    /// not yet `.state` of a child that died between its result and its `unloading` mark reads as a crash: a window
    /// of a few microseconds in which two instances share a directory. And a later [`recover`](crate::recover) of an
    /// attempt this read left behind is the identity only while the record's `observations` still list the attempt, which
    /// [`Policy`](crate::Policy) caps at `max(8, confirmations, max_suspect_attempts)` observations. On Windows a
    /// killed child's lock may be held for a moment after its exit is reported; that too is read without the lock.
    ///
    /// Decide what the attempt came to with [`Evidence::outcome`] and give the outcome and the claim to
    /// [`Pending::new`](crate::Pending::new).
    ///
    /// # Errors
    ///
    /// A file could not be read, or the phase is not one; the attempt's files are left as they are, for
    /// [`recover`](crate::recover) to report.
    pub(crate) fn claim<T: DeserializeOwned>(
        &self,
        attempt: &Attempt,
        exit: Exit,
    ) -> Result<(Evidence<T>, Option<Claim>), UnreadableKind> {
        recover::claim_with_exit(self, attempt, exit)
    }

    /// Records how the attempt's process ended, which only the parent that waited for it knows: a
    /// later [`recover`](crate::recover) judges by it as the parent does now. A child that exited as
    /// it should, with its result, needs no record.
    ///
    /// # Errors
    ///
    /// The file could not be written.
    pub(crate) fn record_child_exit(&self, id: AttemptId, exit: Exit) -> io::Result<()> {
        let is_clean = exit == Exit::Exited(ExitStatus::Code(0))
            && self.part(id, Part::Result).try_exists()?;
        match files::encode_exit(exit).filter(|_| !is_clean) {
            Some(bytes) => files::replace(
                &self.path,
                &files::file_name(id, Part::Exit),
                &files::temp_name(id, Part::Exit),
                &bytes,
            ),
            None => Ok(()),
        }
    }

    /// Records that the parent gave up on the attempt, before it kills the child: the evidence that the end of the
    /// attempt was the parent's doing, which [`recover`](crate::recover) reads as [`Exit::Cancelled`](crate::Exit).
    ///
    /// It is a marker beside the phase and not a phase, because the child's own writes can race a parent's, and a
    /// marker only ever appears. Marking an attempt twice is the same as once.
    ///
    /// # Errors
    ///
    /// The marker could not be made.
    pub(crate) fn mark_cancelled(&self, id: AttemptId) -> io::Result<()> {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.part(id, Part::Cancel))
        {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    }

    /// Deletes the files of an attempt that never had a process: the parent made it with
    /// [`new_attempt`](SentinelDir::new_attempt) and could not start the child. An attempt whose child ran is the
    /// business of [`Pending::commit`](crate::Pending::commit) and [`recover`](crate::recover), never of this.
    ///
    /// # Errors
    ///
    /// A file could not be deleted; the rest were tried.
    pub(crate) fn remove_attempt(&self, attempt: &Attempt) -> io::Result<()> {
        files::remove_all(&self.path, attempt.id).map_err(|undeleted| undeleted.error)
    }

    /// Deletes every file of the attempt an [`Unreadable`] names: the app's call, after it has shown the user or the
    /// report what could not be read. [`recover`](crate::recover) never deletes one.
    ///
    /// # Errors
    ///
    /// A file could not be deleted; the rest were tried.
    pub(crate) fn remove_unreadable(&self, unreadable: &Unreadable) -> io::Result<()> {
        match unreadable.id {
            Some(id) => files::remove_all(&self.path, id).map_err(|undeleted| undeleted.error),
            None => Ok(()),
        }
    }
}

/// 128 random bits from two independent hashers: std's `RandomState` keys each from the OS, 64 bits apiece.
fn random_id() -> AttemptId {
    let half = || RandomState::new().build_hasher().finish().to_le_bytes();
    let (high, low) = (half(), half());
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&high);
    bytes[8..].copy_from_slice(&low);
    AttemptId::from(bytes)
}
