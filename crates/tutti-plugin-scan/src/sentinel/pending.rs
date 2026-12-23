use std::fs::File;

use tutti_plugin_db::AttemptId;

use super::dir::SentinelDir;
use super::files::{self, Undeleted};
use crate::Outcome;

/// The lock on a stale or just-ended attempt, held until the app has saved what the attempt showed.
///
/// An opaque guard, as a `MutexGuard` is: it deletes nothing on drop and releases the lock when it is dropped. Take it
/// from [`SentinelDir::claim`] or [`recover`](crate::recover) and give it to [`Pending::new`].
#[derive(Debug)]
pub(crate) struct Claim {
    pub(super) dir: SentinelDir,
    pub(super) id: AttemptId,
    /// The held lock: two instances cannot both adopt one attempt.
    pub(super) lock: File,
}

impl Claim {
    /// Deletes the attempt's files and releases its lock.
    ///
    /// # Errors
    ///
    /// The first file that could not be deleted; the lock is released either way.
    pub(crate) fn remove(self) -> Result<(), Undeleted> {
        let removed = files::remove_all(self.dir.path(), self.id);
        // On Windows the deleted lock file is delete-pending until this handle closes; a second instance's
        // recovery that meets it skips it.
        drop(self.lock);
        removed
    }
}

/// An [`Outcome`] not yet saved: the one acknowledgement type.
///
/// The app reads the [`outcome`](Pending::outcome), inserts its record into its database and saves, and only then calls
/// [`commit`](Pending::commit), which deletes the attempt's files and releases its lock; there is no other way to
/// delete them. Dropping a `Pending` without committing leaves the files, so the next [`recover`](crate::recover)
/// adopts the attempt again, and folding it twice gives the record once
/// ([`FileRecord::contains_attempt`](tutti_plugin_db::FileRecord::contains_attempt)).
#[must_use = "dropping a Pending leaves its sentinel for the next recovery; call `commit`"]
#[derive(Debug)]
pub(crate) struct Pending {
    outcome: Outcome,
    claim: Option<Claim>,
}

impl Pending {
    /// An outcome and the lock that keeps its attempt's files until [`commit`](Pending::commit). With `None` there is
    /// no sentinel to delete (a child not reaped yet, whose state may still change, or a probe that never ran a
    /// process): `commit` does nothing, and a later recovery finishes the job.
    pub(crate) fn new(outcome: Outcome, claim: Option<Claim>) -> Pending {
        Pending { outcome, claim }
    }

    /// What the attempt came to: the record to insert, or why there is none.
    pub(crate) fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// Deletes the attempt's files and releases its lock. Call it once the app has saved the outcome.
    ///
    /// # Errors
    ///
    /// The first file that could not be deleted. The record is saved all the same, and nothing is lost: the next recovery
    /// adopts the attempt as a repeat of what was saved. The lock is released either way.
    pub(crate) fn commit(self) -> Result<(), Undeleted> {
        self.claim.map_or(Ok(()), Claim::remove)
    }
}
