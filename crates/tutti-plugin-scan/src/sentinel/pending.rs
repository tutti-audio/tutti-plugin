use std::fs::File;
use std::ops::Deref;

use tutti_plugin_db::AttemptId;

use super::dir::SentinelDir;
use super::files;
use crate::Outcome;

/// The lock a recovery holds on a stale attempt until the app has saved what it found.
#[derive(Debug)]
pub(super) struct Claim {
    pub(super) dir: SentinelDir,
    pub(super) id: AttemptId,
    /// The held lock: two instances cannot both adopt one attempt.
    pub(super) lock: File,
}

/// An [`Outcome`] not yet saved: the one acknowledgement type. It derefs to the outcome.
///
/// Whatever holds the attempt's files (a recovery) keeps them, and the attempt's lock, until [`commit`](Pending::commit)
/// has run the app's save and it returned `Ok`; there is no other way to delete them. Dropping a `Pending` without
/// committing leaves the files, so the next [`recover`](crate::recover) adopts the attempt again, and folding it twice
/// gives the row once ([`FileRecord::contains_attempt`](tutti_plugin_db::FileRecord::contains_attempt)).
#[must_use = "dropping a Pending leaves its sentinel for the next recovery; call `commit`"]
#[derive(Debug)]
pub struct Pending {
    outcome: Outcome,
    claim: Option<Claim>,
}

impl Pending {
    pub(super) fn new(outcome: Outcome, claim: Claim) -> Pending {
        Pending {
            outcome,
            claim: Some(claim),
        }
    }

    /// An outcome with no sentinel to delete: a child not reaped yet, whose state may still change. `commit` runs the
    /// save and nothing more; a later recovery finishes the job.
    pub fn without_sentinel(outcome: Outcome) -> Pending {
        Pending {
            outcome,
            claim: None,
        }
    }

    /// Runs `save` with the outcome and, only if it returned `Ok`, deletes the attempt's files.
    ///
    /// `save` is where the app applies the change to its database and writes its cache. A failed `save` returns its
    /// error and leaves the files. A deletion that fails after a successful save is logged and otherwise ignored: the
    /// next recovery adopts the attempt as a repeat of what was saved.
    ///
    /// # Errors
    ///
    /// What `save` returned.
    pub fn commit<E>(self, save: impl FnOnce(&Outcome) -> Result<(), E>) -> Result<(), E> {
        save(&self.outcome)?;
        if let Some(claim) = self.claim {
            if let Err(error) = files::remove_all(claim.dir.path(), claim.id) {
                tracing::warn!(attempt = %claim.id, %error, "a sentinel's files were not all deleted");
            }
            // On Windows the deleted lock file is delete-pending until this handle closes; a second instance's
            // recovery that meets it skips it.
            drop(claim.lock);
        }
        Ok(())
    }
}

impl Deref for Pending {
    type Target = Outcome;

    fn deref(&self) -> &Outcome {
        &self.outcome
    }
}
