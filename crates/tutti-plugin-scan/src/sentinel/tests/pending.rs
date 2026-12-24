//! `Pending::commit`: the sentinel is deleted by it and by nothing else.

use crate::{NotRecorded, Pending};
use tutti_plugin_db::{Database, Status};

use super::{fixture, only};
use crate::test_support::{file, recorded};

/// A directory with one stale attempt, its holder gone: loading and nothing more.
fn stale(fx: &super::Fixture) {
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
}

#[test]
fn commit_deletes_every_file_of_the_attempt_after_the_app_saved() {
    let fx = fixture();
    stale(&fx);
    let pending = only(fx.recover(&Database::new()));
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    let mut saved = Database::new();
    // The files are still there while the app saves.
    let (record, _) = recorded(pending.outcome().clone());
    saved.insert(record).unwrap();
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    pending.commit().unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
    assert_eq!(saved.records().len(), 1);
    let again = fx.recover(&saved);
    assert!(again.pending.is_empty() && again.unreadable.is_empty());
}

#[test]
fn commit_leaves_the_files_of_every_other_attempt() {
    let fx = fixture();
    stale(&fx);
    let (other, sentinel) = fx.lock_attempt(&file("b.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let kept = ["input", "lock", "state"].map(|extension| fx.file(&other, extension));
    let mut pending = fx.recover(&Database::new()).pending;
    assert_eq!(pending.len(), 2);
    pending.retain(|pending| {
        let (record, _) = recorded(pending.outcome().clone());
        record.file == file("a.clap")
    });
    pending
        .pop()
        .expect("the attempt on a.clap")
        .commit()
        .unwrap();
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    for path in &kept {
        assert!(path.exists(), "{path:?}");
    }
}

#[test]
fn a_pending_that_is_dropped_leaves_the_sentinel_and_releases_the_lock() {
    let fx = fixture();
    stale(&fx);
    let pending = only(fx.recover(&Database::new()));
    drop(pending);
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    assert_eq!(fx.recover(&Database::new()).pending.len(), 1);
}

#[test]
fn a_dropped_pending_is_adopted_as_the_identity_once_saved() {
    let fx = fixture();
    stale(&fx);
    let first = only(fx.recover(&Database::new()));
    let (record, _) = recorded(first.outcome().clone());
    let mut db = Database::new();
    db.insert(record.clone()).unwrap();
    // Saved, then the app died before it committed.
    drop(first);
    let second = only(fx.recover(&db));
    let (again, retry) = recorded(second.outcome().clone());
    assert_eq!(again, record);
    assert!(!retry);
    second.commit().unwrap();
    assert!(fx.recover(&db).pending.is_empty());
}

#[test]
fn a_pending_without_a_claim_deletes_nothing() {
    let fx = fixture();
    stale(&fx);
    let recovered = only(fx.recover(&Database::new()));
    let outcome = recovered.outcome().clone();
    // The stale attempt's files stay; a pending built from a value has none of its own to delete.
    drop(recovered);
    let before = fx.extensions();
    let pending = Pending::new(outcome.clone(), None);
    assert_eq!(pending.outcome(), &outcome);
    pending.commit().unwrap();
    assert_eq!(fx.extensions(), before);
}

#[test]
fn an_unrecorded_outcome_commits_like_any_other() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    drop(sentinel);
    let pending = only(fx.recover(&Database::new()));
    assert!(matches!(
        pending.outcome().result,
        Err(NotRecorded::NeverStarted(_))
    ));
    pending.commit().unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
}

#[test]
fn the_suspect_a_pending_holds_is_the_record_the_app_applies() {
    let fx = fixture();
    stale(&fx);
    let pending = only(fx.recover(&Database::new()));
    let (record, retry) = recorded(pending.outcome().clone());
    assert!(retry);
    assert!(matches!(record.status, Status::Suspected(_)));
    pending.commit().unwrap();
}

#[test]
fn a_deletion_that_fails_keeps_the_lock_for_the_next_recovery() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    // A directory where the cancel marker would be: it cannot be deleted as a file.
    let cancel = fx.file(&attempt, "cancel");
    std::fs::create_dir(&cancel).unwrap();
    let pending = only(fx.recover(&Database::new()));
    let undeleted = pending.commit().expect_err("the marker cannot be deleted");
    assert_eq!(undeleted.path, cancel);
    assert!(std::error::Error::source(&undeleted).is_some());
    assert!(
        fx.file(&attempt, "lock").exists(),
        "the lock goes last, and only if the rest did"
    );
    assert!(!fx.file(&attempt, "input").exists());
    assert!(!fx.file(&attempt, "state").exists());
    // The next recovery finds the lock, finds nothing of the attempt to read, and tries the deletion again.
    let again = fx.recover(&Database::new());
    assert!(again.pending.is_empty() && again.unreadable.is_empty());
}
