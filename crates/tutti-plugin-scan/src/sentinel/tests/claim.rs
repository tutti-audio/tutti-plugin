//! `SentinelDir::claim`: the parent that watched the process takes its attempt's lock before it reads the files.

use crate::Task;
use crate::{ChildResult, Exit, ExitStatus, NotRecorded, Pending, Phase, Policy};
use tutti_plugin_db::Database;

use super::fixture;
use crate::test_support::file;

const CRASHED: Exit = Exit::Exited(ExitStatus::Signal(11));

#[test]
fn a_claimed_attempt_is_read_and_cannot_be_adopted_by_a_second_recovery() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);

    let (probe, claim) = fx.dir.claim(&attempt, CRASHED).unwrap();
    assert!(claim.is_some());
    assert_eq!(probe.child_result, ChildResult::Missing);
    assert_eq!(probe.phase, Some(Phase::Loading));
    assert_eq!(probe.exit, CRASHED);
    // A second instance's recovery meets the held lock and leaves the attempt to its claimant.
    let recovered = fx.recover(&Database::new());
    assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());

    let pending = Pending::new(
        probe.outcome(&file("a.clap"), None, &Policy::default()),
        claim,
    );
    assert!(pending.outcome().result.is_ok());
    pending.commit().unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
}

#[test]
fn an_attempt_whose_lock_another_holder_keeps_is_read_without_a_sentinel_to_delete() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();

    let (probe, claim) = fx.dir.claim(&attempt, CRASHED).unwrap();
    assert!(claim.is_none());
    assert_eq!(probe.phase, Some(Phase::Loading));
    let pending = Pending::new(
        probe.outcome(&file("a.clap"), None, &Policy::default()),
        claim,
    );
    pending.commit().unwrap();
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    drop(sentinel);
}

#[test]
fn an_attempt_that_never_published_a_lock_reads_as_never_started() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(
            Task::Describe(file("a.clap")),
            crate::test_support::ts(1),
            false,
            super::LIMIT,
        )
        .unwrap();
    let (probe, claim) = fx
        .dir
        .claim(&attempt, Exit::Exited(ExitStatus::Code(127)))
        .unwrap();
    assert!(claim.is_none());
    let pending = Pending::new(
        probe.outcome(&file("a.clap"), None, &Policy::default()),
        claim,
    );
    assert!(matches!(
        pending.outcome().result,
        Err(NotRecorded::NeverStarted(Exit::Exited(ExitStatus::Code(
            127
        ))))
    ));
}

#[test]
fn an_attempt_that_never_had_a_process_is_removed_with_its_input() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(
            Task::Describe(file("a.clap")),
            crate::test_support::ts(1),
            false,
            super::LIMIT,
        )
        .unwrap();
    assert_eq!(fx.extensions(), ["input"]);
    fx.dir.remove_attempt(&attempt).unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
    // Twice is once.
    fx.dir.remove_attempt(&attempt).unwrap();
}
