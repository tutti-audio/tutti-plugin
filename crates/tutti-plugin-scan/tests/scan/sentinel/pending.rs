//! `Pending::commit`: the sentinel is deleted only after the app's save returned `Ok`.

use tutti_plugin_db::{Database, Status};
use tutti_plugin_scan::{NotRecorded, Pending};

use super::{fixture, only};
use crate::support::{file, recorded};

/// A directory with one stale attempt, its holder gone: loading and nothing more.
fn stale(fx: &super::Fixture) {
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
}

#[test]
fn commit_saves_then_deletes_every_file_of_the_attempt() {
    let fx = fixture();
    stale(&fx);
    let pending = only(fx.recover(&Database::new()));
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    let mut saved = Database::new();
    let outcome = (*pending).clone();
    pending
        .commit(|o| {
            // The files are still there while the app saves.
            assert_eq!(fx.extensions(), ["input", "lock", "state"]);
            assert_eq!(*o, outcome);
            let (row, _) = recorded(o.clone());
            saved
                .insert(row)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
        .unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
    assert_eq!(saved.len(), 1);
    let again = fx.recover(&saved);
    assert!(again.pending.is_empty() && again.unreadable.is_empty());
}

#[test]
fn a_failed_save_keeps_the_sentinel_and_returns_the_error() {
    let fx = fixture();
    stale(&fx);
    let pending = only(fx.recover(&Database::new()));
    let result = pending.commit(|_| Err("disk full"));
    assert_eq!(result, Err("disk full"));
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    // The next recovery adopts it again.
    assert_eq!(fx.recover(&Database::new()).pending.len(), 1);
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
    let (row, _) = recorded((*first).clone());
    let mut db = Database::new();
    db.insert(row.clone()).unwrap();
    // Saved, then the app died before it committed.
    drop(first);
    let second = only(fx.recover(&db));
    let (again, retry) = recorded((*second).clone());
    assert_eq!(again, row);
    assert!(!retry);
    second.commit(|_| Ok::<(), ()>(())).unwrap();
    assert!(fx.recover(&db).pending.is_empty());
}

#[test]
fn a_pending_without_a_sentinel_only_saves() {
    let fx = fixture();
    stale(&fx);
    let recovered = only(fx.recover(&Database::new()));
    let outcome = (*recovered).clone();
    // The stale attempt's files stay; a pending built from a value has none of its own to delete.
    drop(recovered);
    let before = fx.extensions();
    let mut saves = 0;
    Pending::without_sentinel(outcome.clone())
        .commit(|o| {
            assert_eq!(*o, outcome);
            saves += 1;
            Ok::<(), ()>(())
        })
        .unwrap();
    assert_eq!(saves, 1);
    assert_eq!(fx.extensions(), before);
    let unsaved = Pending::without_sentinel(tutti_plugin_scan::Outcome {
        result: Err(NotRecorded::Cancelled),
        ..outcome
    });
    assert_eq!(unsaved.result, Err(NotRecorded::Cancelled));
    assert!(unsaved.commit(|_| Err::<(), _>(())).is_err());
}

#[test]
fn an_unrecorded_outcome_commits_like_any_other() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    drop(sentinel);
    let pending = only(fx.recover(&Database::new()));
    assert!(matches!(pending.result, Err(NotRecorded::NeverStarted(_))));
    pending
        .commit(|o| {
            assert!(o.result.is_err(), "nothing to apply");
            Ok::<(), ()>(())
        })
        .unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
}

#[test]
fn the_suspect_a_pending_holds_is_the_row_the_app_applies() {
    let fx = fixture();
    stale(&fx);
    let pending = only(fx.recover(&Database::new()));
    let (row, retry) = recorded((*pending).clone());
    assert!(retry);
    assert!(matches!(row.status, Status::Suspected(_)));
    pending.commit(|_| Ok::<(), ()>(())).unwrap();
}

#[test]
fn a_deletion_that_fails_keeps_the_lock_for_the_next_recovery() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    // A directory where the cancel marker would be: it cannot be deleted as a file.
    std::fs::create_dir(fx.file(&attempt, "cancel")).unwrap();
    let pending = only(fx.recover(&Database::new()));
    // The save is what the app is owed: the failed cleanup is logged, never an error to it.
    pending.commit(|_| Ok::<(), ()>(())).unwrap();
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
