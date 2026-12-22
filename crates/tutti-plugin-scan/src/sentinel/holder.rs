use std::fs::File;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use tutti_plugin_db::{AttemptId, Contents};

use super::dir::SentinelDir;
use super::files::{self, Part};
use super::frame;
use crate::{DescribeError, Phase};

/// What a [`Sentinel`] and its [`PhaseWriter`]s share: the attempt and the phase last written.
#[derive(Debug)]
pub(super) struct SharedState {
    pub(super) dir: SentinelDir,
    pub(super) id: AttemptId,
    /// The phase in `.state`. Its lock is held across a write, so a phase never goes back and two threads cannot
    /// reorder the renames.
    pub(super) phase: Mutex<Option<Phase>>,
}

impl SharedState {
    /// Writes `phase` unless the file holds one that outranks it or equals it.
    fn mark(&self, phase: Phase) -> io::Result<()> {
        let mut current = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        if current.is_some_and(|current| current >= phase) {
            return Ok(());
        }
        files::replace(
            self.dir.path(),
            &files::file_name(self.id, Part::State),
            &files::temp_name(self.id, Part::State),
            &[files::phase_byte(phase)],
        )?;
        *current = Some(phase);
        Ok(())
    }
}

/// The holder of an attempt's lock: the process that runs plugin code.
///
/// It exists only while that process lives and holds the lock; dropping it releases the lock and leaves the files,
/// for the parent or the next [`recover`](crate::recover) to read. Take it from [`SentinelDir::lock`].
#[derive(Debug)]
pub struct Sentinel {
    shared: Arc<SharedState>,
    /// The held lock; the handle's life is the lock's.
    lock: File,
}

impl Sentinel {
    pub(super) fn new(shared: Arc<SharedState>, lock: File) -> Self {
        Sentinel { shared, lock }
    }

    /// Records that plugin code is about to run: the last act before it does. A phase file that says `loading` with
    /// no result is a crash inside plugin code.
    ///
    /// # Errors
    ///
    /// The state could not be written.
    pub fn mark_loading(&self) -> io::Result<()> {
        self.shared.mark(Phase::Loading)
    }

    /// Writes the child's description: to `<id>.result.tmp`, synced, and renamed into place, so a reader sees all of it
    /// or none. Once a result is there it wins over how the process ends.
    ///
    /// # Errors
    ///
    /// The description could not be encoded or written.
    pub fn write_result(&self, described: &Result<Contents, DescribeError>) -> io::Result<()> {
        let frame = frame::encode(described)?;
        files::replace(
            self.shared.dir.path(),
            &files::file_name(self.shared.id, Part::Result),
            &files::temp_name(self.shared.id, Part::Result),
            &frame,
        )
    }

    /// Records that the result is written and the module is unloading, which is where a plugin may hang or crash
    /// after it delivered.
    ///
    /// # Errors
    ///
    /// The state could not be written.
    pub fn mark_unloading(&self) -> io::Result<()> {
        self.shared.mark(Phase::Unloading)
    }

    /// A handle that writes the phases only a watcher thread writes.
    pub fn phase_writer(&self) -> PhaseWriter {
        PhaseWriter {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Deletes every file of the attempt, the lock last, and releases the lock: for an app that described in-process
    /// and has what it needs. A file that is not there is deleted already.
    ///
    /// # Errors
    ///
    /// A file could not be deleted; the rest were tried, and the next recovery finishes what is left.
    pub fn remove(self) -> io::Result<()> {
        // The lock is held to the end, so nobody can adopt the attempt while its files go. On Windows the lock file is
        // delete-pending until the handle closes below, and a recovery that meets it skips it (`recover`).
        let removed = files::remove_all(self.shared.dir.path(), self.shared.id)
            .map_err(|undeleted| undeleted.error);
        drop(self.lock);
        removed
    }
}

/// Writes the phases a watcher thread writes: the parent vanished, the child's own backstop ran out.
///
/// A phase is written only if it outranks the one there, so a watcher that wakes after the child moved on writes
/// nothing. Cloning shares the attempt.
#[derive(Clone, Debug)]
pub struct PhaseWriter {
    shared: Arc<SharedState>,
}

impl PhaseWriter {
    /// Records that the child saw its parent vanish.
    ///
    /// # Errors
    ///
    /// The state could not be written.
    pub fn mark_abandoned(&self) -> io::Result<()> {
        self.shared.mark(Phase::Abandoned)
    }

    /// Records that the child's own backstop ran out.
    ///
    /// # Errors
    ///
    /// The state could not be written.
    pub fn mark_expired(&self) -> io::Result<()> {
        self.shared.mark(Phase::Expired)
    }
}
