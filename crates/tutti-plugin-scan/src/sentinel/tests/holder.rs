//! What a holder writes: the phase that never goes back, the result that is whole or absent.

use std::fs;
use std::thread;

use crate::{DescribeError, NotRecorded};
use tutti_plugin_db::{Database, FailureKind, Status};

use super::{described, fixture, only};
use crate::test_support::{file, not_recorded, recorded};

/// The kind of the suspect a recovery of the directory records.
fn suspected_kind(fx: &super::Fixture) -> FailureKind {
    let pending = only(fx.recover(&Database::new()));
    let (record, _) = recorded(pending.outcome().clone());
    let Status::Suspected(failure) = record.status else {
        panic!("expected a suspect, got {:?}", record.status)
    };
    failure.kind
}

#[test]
fn the_state_file_is_one_byte_for_the_phase() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    // 1 loading, 2 unloading, 3 abandoned, 4 expired.
    let phase =
        |expected: u8| assert_eq!(fs::read(fx.file(&attempt, "state")).unwrap(), [expected]);
    sentinel.mark_loading().unwrap();
    phase(1);
    sentinel.mark_unloading().unwrap();
    phase(2);
    let writer = sentinel.phase_writer();
    writer.mark_abandoned().unwrap();
    phase(3);
    writer.mark_expired().unwrap();
    phase(4);
}

#[test]
fn a_phase_never_goes_back() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.mark_unloading().unwrap();
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    // Still `unloading`, with no result: the result was lost, not a crash while loading.
    assert_eq!(not_recorded_of(&fx), NotRecorded::ResultLost);
}

fn not_recorded_of(fx: &super::Fixture) -> NotRecorded {
    let pending = only(fx.recover(&Database::new()));
    not_recorded(pending.outcome().clone())
}

#[test]
fn a_late_abandoned_does_not_undo_an_expired() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    let writer = sentinel.phase_writer();
    writer.mark_expired().unwrap();
    writer.mark_abandoned().unwrap();
    drop(sentinel);
    assert_eq!(
        suspected_kind(&fx),
        FailureKind::TimedOut {
            limit: super::LIMIT
        }
    );
}

#[test]
fn an_abandoned_child_blames_nobody() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.phase_writer().mark_abandoned().unwrap();
    drop(sentinel);
    assert_eq!(not_recorded_of(&fx), NotRecorded::Abandoned);
}

#[test]
fn a_watcher_thread_writes_through_a_clone_of_the_writer() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    let writer = sentinel.phase_writer();
    thread::spawn(move || writer.mark_abandoned().unwrap())
        .join()
        .unwrap();
    // The main thread's own later phase outranks nothing it did not write over: `unloading` < `abandoned`.
    sentinel.mark_unloading().unwrap();
    drop(sentinel);
    assert_eq!(not_recorded_of(&fx), NotRecorded::Abandoned);
}

#[test]
fn a_result_is_all_there_or_not_there_and_leaves_no_temporary_file() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    assert!(!fx.file(&attempt, "result").exists());
    sentinel.write_result(&described()).unwrap();
    assert!(fx.file(&attempt, "result").exists());
    sentinel.mark_loading().unwrap();
    assert_eq!(fx.extensions(), ["input", "lock", "result", "state"]);
}

#[test]
fn the_latest_result_replaces_an_earlier_one_whole() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.write_result(&described()).unwrap();
    let failed: Result<tutti_plugin_db::Contents, _> = Err(DescribeError {
        kind: FailureKind::Refused,
        message: None,
    });
    sentinel.write_result(&failed).unwrap();
    drop(sentinel);
    let pending = only(fx.recover(&Database::new()));
    let (record, _) = recorded(pending.outcome().clone());
    assert!(matches!(record.status, Status::Failed(_)));
}
