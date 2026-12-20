//! Where each file of an attempt is and how it is written: the layout [`sentinel`](super) documents.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use tutti_plugin_db::AttemptId;

use crate::Phase;

/// One of an attempt's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Input,
    Lock,
    State,
    Result,
    Cancel,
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
        }
    }

    /// The part a file name's extension names, with `tmp` as whether it is a replacement's temporary file.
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
        ]
        .into_iter()
        .find(|part| part.extension() == name)?;
        // Only the files that are replaced have a temporary one.
        (!tmp || matches!(part, Part::State | Part::Result)).then_some((part, tmp))
    }
}

/// The attempt and the part a file name in the sentinel directory names, or `None` for any other file.
///
/// The id must be written as this crate writes it (lowercase), so a foreign file is never mistaken for ours.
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

/// Writes `bytes` to a file named `name` in `dir`: to a temporary file beside it, synced, then renamed over any
/// file there, so a reader sees the old file or the new one whole.
pub(super) fn replace(dir: &Path, name: &str, temp: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = dir.join(temp);
    let written = File::create(&temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let moved = written.and_then(|()| rename(&temp, &dir.join(name)));
    if moved.is_err() {
        // The temporary file is ours alone: an attempt has one writer of each part at a time.
        let _ = fs::remove_file(&temp);
    }
    moved
}

/// `fs::rename`, trying again where Windows refuses a rename over a file another process has open at that moment.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    const TRIES: u32 = 20;
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(error)
                if cfg!(windows)
                    && error.kind() == io::ErrorKind::PermissionDenied
                    && tries < TRIES =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

/// Deletes the files of an attempt: result, state, cancel, input, and the lock last, so a crash in the middle
/// leaves the lock for the next recovery to finish. A file that is not there is deleted already. Every file but the
/// lock is tried; the lock goes only if they all went, so a deletion that failed is also left for the next recovery.
/// The first error is returned.
pub(super) fn remove_all(dir: &Path, id: AttemptId) -> io::Result<()> {
    let others = [
        file_name(id, Part::Result),
        file_name(id, Part::State),
        file_name(id, Part::Cancel),
        file_name(id, Part::Input),
        temp_name(id, Part::Result),
        temp_name(id, Part::State),
    ];
    let mut first: Option<io::Error> = None;
    for name in &others {
        if let Err(error) = remove(&dir.join(name)) {
            first.get_or_insert(error);
        }
    }
    match first {
        Some(error) => Err(error),
        None => remove(&dir.join(file_name(id, Part::Lock))),
    }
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
