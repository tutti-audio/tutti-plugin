//! Where each file of an attempt is and how it is written: the layout [`sentinel`](super)
//! documents.

use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tutti_plugin_db::AttemptId;

use crate::{Exit, ExitStatus, Phase};

/// One of an attempt's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Input,
    Lock,
    State,
    Result,
    Cancel,
    Exit,
}

impl Part {
    /// The file name's extension.
    pub(super) fn extension(self) -> &'static str {
        match self {
            Part::Input => "input",
            Part::Lock => "lock",
            Part::State => "state",
            Part::Result => "result",
            Part::Cancel => "cancel",
            Part::Exit => "exit",
        }
    }

    /// The part a file name's extension names, with `tmp` as whether it is a replacement's
    /// temporary file.
    pub(super) fn from_extension(extension: &str) -> Option<(Part, bool)> {
        let (name, tmp) = match extension.strip_suffix(".tmp") {
            Some(name) => (name, true),
            None => (extension, false),
        };
        let part = [
            Part::Input,
            Part::Lock,
            Part::State,
            Part::Result,
            Part::Cancel,
            Part::Exit,
        ]
        .into_iter()
        .find(|part| part.extension() == name)?;
        // Only the files that are replaced have a temporary one.
        (!tmp || matches!(part, Part::State | Part::Result | Part::Exit)).then_some((part, tmp))
    }
}

/// The attempt and the part a file name in the sentinel directory names, or `None` for any other
/// file.
///
/// The id must be written as this crate writes it (lowercase), so a foreign file is never mistaken
/// for ours.
pub(super) fn parse_name(name: &str) -> Option<(AttemptId, Part, bool)> {
    let (id, extension) = name.split_once('.')?;
    let attempt: AttemptId = id.parse().ok()?;
    if attempt.to_string() != id {
        return None;
    }
    let (part, tmp) = Part::from_extension(extension)?;
    Some((attempt, part, tmp))
}

pub(super) fn file_name(id: AttemptId, part: Part) -> String {
    format!("{id}.{}", part.extension())
}

pub(super) fn temp_name(id: AttemptId, part: Part) -> String {
    format!("{id}.{}.tmp", part.extension())
}

/// The byte `.state` holds for a phase.
pub(super) fn phase_byte(phase: Phase) -> u8 {
    match phase {
        Phase::Loading => 1,
        Phase::Unloading => 2,
        Phase::Abandoned => 3,
        Phase::Expired => 4,
    }
}

pub(super) fn phase_from_byte(byte: u8) -> Option<Phase> {
    [
        Phase::Loading,
        Phase::Unloading,
        Phase::Abandoned,
        Phase::Expired,
    ]
    .into_iter()
    .find(|phase| phase_byte(*phase) == byte)
}

/// What `.exit` holds for how a process ended: a byte for the way and four for its number. `None`
/// for the ends it does not record.
pub(super) fn exit_bytes(exit: Exit) -> Option<[u8; 5]> {
    let (way, number) = match exit {
        Exit::Exited(ExitStatus::Code(code)) => (1, code),
        Exit::Exited(ExitStatus::Signal(signal)) => (2, signal),
        Exit::KilledAtLimit => (3, 0),
        // `.cancel` says the one, and there is nothing to say of the other.
        Exit::Cancelled | Exit::Unknown => return None,
    };
    let [a, b, c, d] = number.to_le_bytes();
    Some([way, a, b, c, d])
}

pub(super) fn exit_from_bytes(bytes: &[u8]) -> Option<Exit> {
    let &[way, a, b, c, d] = bytes else {
        return None;
    };
    let number = i32::from_le_bytes([a, b, c, d]);
    match way {
        1 => Some(Exit::Exited(ExitStatus::Code(number))),
        2 => Some(Exit::Exited(ExitStatus::Signal(number))),
        3 => Some(Exit::KilledAtLimit),
        _ => None,
    }
}

/// Writes `bytes` to a file named `name` in `dir`: to a temporary file beside it, synced, then
/// renamed over any file there and the directory synced, so a reader sees the old file or the new
/// one whole.
///
/// On Windows an antivirus scanner or an indexer may hold a file for a moment, and creating or
/// renaming it is refused then; both steps are tried again for at most [`RETRY_FOR`], after which
/// the error of the last try is returned (`PermissionDenied`, or the OS error 32 or 33).
pub(super) fn replace(dir: &Path, name: &str, temp: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = dir.join(temp);
    let written = retrying(|| File::create(&temp)).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let moved = written.and_then(|()| retrying(|| fs::rename(&temp, dir.join(name))));
    match moved {
        Ok(()) => sync_dir(dir),
        Err(error) => {
            // The temporary file is ours alone: an attempt has one writer of each part at a time.
            let _ = fs::remove_file(&temp);
            Err(error)
        }
    }
}

/// How long a refused create or rename is tried again on Windows.
pub(super) const RETRY_FOR: Duration = Duration::from_millis(400);
const RETRY_EVERY: Duration = Duration::from_millis(10);

/// Whether a refusal is the kind a moment's wait mends: Windows' access denied (5), sharing
/// violation (32) and lock violation (33). The kinds do not name the last two (std maps only 5), so
/// the OS code is read.
pub(super) fn is_transient(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

/// Runs `operation`, and on Windows runs it again while it fails transiently, for at most
/// [`RETRY_FOR`].
pub(super) fn retrying<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let tries = if cfg!(windows) {
        RETRY_FOR.as_millis() / RETRY_EVERY.as_millis()
    } else {
        0
    };
    let mut retried = 0;
    loop {
        match operation() {
            Err(error) if retried < tries && is_transient(&error) => {
                retried += 1;
                std::thread::sleep(RETRY_EVERY);
            }
            result => return result,
        }
    }
}

/// Syncs a directory, so a file made, renamed or deleted in it survives a power cut. On Windows
/// there is nothing to sync: NTFS journals its metadata, and a directory cannot be opened as a
/// file.
pub(super) fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(unix) {
        match File::open(dir).and_then(|dir| dir.sync_all()) {
            // A file system that cannot sync a directory has nothing to lose that a sync would save.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
                ) => {}
            result => return result,
        }
    }
    Ok(())
}

/// A sentinel file that could not be deleted, and why. It stays on disk, and a later
/// [`recover`](crate::recover) tries it again.
#[derive(Debug)]
#[non_exhaustive]
pub(crate) struct Undeleted {
    /// The file.
    pub(crate) path: PathBuf,
    /// What the OS said.
    pub(crate) error: io::Error,
}

impl fmt::Display for Undeleted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the sentinel file {} was not deleted",
            self.path.display()
        )
    }
}

impl Error for Undeleted {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.error)
    }
}

/// Deletes the files of an attempt: the input first, then result, state, cancel, exit, and the lock
/// last.
/// A file that is not there is deleted already. With the input gone, a lock that is left says
/// "saved, only the cleanup is unfinished", which recovery finishes without folding anything again;
/// the lock is deleted last, and only if every other deletion went, so a deletion that failed is
/// also left for the next recovery. Every file but the lock is tried; the first that could not be
/// deleted is returned.
pub(super) fn remove_all(dir: &Path, id: AttemptId) -> Result<(), Undeleted> {
    let others = [
        file_name(id, Part::Input),
        file_name(id, Part::Result),
        file_name(id, Part::State),
        file_name(id, Part::Cancel),
        file_name(id, Part::Exit),
        temp_name(id, Part::Exit),
        temp_name(id, Part::Result),
        temp_name(id, Part::State),
    ];
    let mut first = None;
    for name in &others {
        let path = dir.join(name);
        if let Err(error) = remove(&path) {
            first.get_or_insert(Undeleted { path, error });
        }
    }
    if let Some(undeleted) = first {
        return Err(undeleted);
    }
    let lock = dir.join(file_name(id, Part::Lock));
    remove(&lock)
        .and_then(|()| sync_dir(dir))
        .map_err(|error| Undeleted { path: lock, error })
}

/// `fs::remove_file`, where a file that is not there is deleted already.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

pub(super) fn path_in(dir: &Path, id: AttemptId, part: Part) -> PathBuf {
    dir.join(file_name(id, part))
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn windows_access_denied_sharing_and_lock_violations_are_transient() {
        for code in [5, 32, 33] {
            assert!(is_transient(&io::Error::from_raw_os_error(code)), "{code}");
        }
    }

    #[test]
    fn other_errors_are_not_transient() {
        for code in [0, 2, 3, 6, 31, 34, 87, 183] {
            assert!(!is_transient(&io::Error::from_raw_os_error(code)), "{code}");
        }
        assert!(!is_transient(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        assert!(!is_transient(&io::Error::other("no code")));
    }

    #[test]
    fn a_refusal_is_tried_again_only_where_windows_makes_it_transient() {
        let mut calls: u128 = 0;
        let result: io::Result<()> = retrying(|| {
            calls += 1;
            Err(io::Error::from_raw_os_error(32))
        });
        assert!(result.is_err());
        let tries = if cfg!(windows) {
            1 + RETRY_FOR.as_millis() / RETRY_EVERY.as_millis()
        } else {
            1
        };
        assert_eq!(calls, tries);
    }

    #[test]
    fn an_error_that_is_not_transient_is_returned_at_once() {
        let mut calls = 0;
        let result: io::Result<()> = retrying(|| {
            calls += 1;
            Err(io::Error::from_raw_os_error(2))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
}
