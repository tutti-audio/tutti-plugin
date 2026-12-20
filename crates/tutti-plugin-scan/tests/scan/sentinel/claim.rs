//! `SentinelDir::claim`: the parent that watched the process takes its attempt's lock before it reads the files.

use tutti_plugin_db::{Database, Lane};
use tutti_plugin_scan::{Delivery, Ended, ExitStatus, Phase, Policy, Unrecorded};

use super::fixture;
use crate::support::file;

const CRASHED: Ended = Ended::Exited(ExitStatus::Signal(11));

#[test]
fn a_claimed_attempt_is_read_and_cannot_be_adopted_by_a_second_recovery() {
    let fx = fixture();
    let (attempt, sentinel) = fx.arm(&file("a.clap"), 1, Lane::Shared);
    sentinel.mark_loading().unwrap();
    drop(sentinel);

    let claimed = fx.dir.claim(&attempt, CRASHED).unwrap();
    assert_eq!(claimed.probe.delivery, Delivery::Missing);
    assert_eq!(claimed.probe.phase, Some(Phase::Loading));
    assert_eq!(claimed.probe.ended, CRASHED);
    // A second instance's recovery meets the held lock and leaves the attempt to its claimant.
    let recovered = fx.recover(&Database::new());
    assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());

    let pending = claimed.pending(None, &Policy::default());
    assert!(pending.result.is_ok());
    pending.commit(|_| Ok::<(), ()>(())).unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
}

#[test]
fn an_attempt_whose_lock_another_holder_keeps_is_read_without_a_sentinel_to_delete() {
    let fx = fixture();
    let (attempt, sentinel) = fx.arm(&file("a.clap"), 1, Lane::Shared);
    sentinel.mark_loading().unwrap();

    let claimed = fx.dir.claim(&attempt, CRASHED).unwrap();
    assert_eq!(claimed.probe.phase, Some(Phase::Loading));
    let pending = claimed.pending(None, &Policy::default());
    pending.commit(|_| Ok::<(), ()>(())).unwrap();
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
    drop(sentinel);
}

#[test]
fn an_attempt_that_never_published_a_lock_reads_as_never_started() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(
            &file("a.clap"),
            crate::support::ts(1),
            Lane::Shared,
            super::LIMIT,
        )
        .unwrap();
    let claimed = fx
        .dir
        .claim(&attempt, Ended::Exited(ExitStatus::Code(127)))
        .unwrap();
    let pending = claimed.pending(None, &Policy::default());
    assert!(matches!(
        pending.result,
        Err(Unrecorded::NeverStarted(Ended::Exited(ExitStatus::Code(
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
            &file("a.clap"),
            crate::support::ts(1),
            Lane::Shared,
            super::LIMIT,
        )
        .unwrap();
    assert_eq!(fx.extensions(), ["input"]);
    fx.dir.remove_attempt(&attempt).unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
    // Twice is once.
    fx.dir.remove_attempt(&attempt).unwrap();
}
