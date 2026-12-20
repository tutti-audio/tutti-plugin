//! `ProbeResult::outcome`: step one's table row by row, then step two's, over constructed results and rows.

use tutti_plugin_db::{Crash, FailureKind, Interruption, IoKind, MalformedKind, Note, Status};
use tutti_plugin_scan::{
    ChildResult, Exit, ExitStatus, NotRecorded, Phase, Policy, ProbeResult, SCANNER_VERSION,
    WireError,
};

use crate::support::{
    LIMIT, attempt, contents, crash, described, failed, failure, file, file_sized, fold, id,
    interrupted, is_failed, is_suspected, not_recorded, notes, recorded, timeout, ts, with_result,
    without_result,
};

fn policy() -> Policy {
    Policy::default()
}

/// The kind a single unconfirmed sighting recorded.
fn sighted(result: &ProbeResult) -> FailureKind {
    let (row, _) = recorded(result.outcome(None, &policy()));
    failure(&row).kind.clone()
}

fn not_alone(n: u8) -> tutti_plugin_scan::Attempt {
    attempt(n, &file("a.clap"), false)
}

fn alone(n: u8) -> tutti_plugin_scan::Attempt {
    attempt(n, &file("a.clap"), true)
}

// ---- step one ----------------------------------------------------------------------------------------------

#[test]
fn a_corrupt_result_is_the_probes_failure_whatever_else_was_seen() {
    for error in [
        WireError::BuildMismatch,
        WireError::Corrupt,
        WireError::Truncated,
    ] {
        for phase in [None, Some(Phase::Loading), Some(Phase::Unloading)] {
            for exit in [
                Exit::Exited(ExitStatus::Signal(11)),
                Exit::KilledAtLimit,
                Exit::Cancelled,
                Exit::Unknown,
            ] {
                let result = ProbeResult {
                    attempt: not_alone(1),
                    child_result: ChildResult::Unreadable(error),
                    phase,
                    exit,
                };
                assert_eq!(
                    not_recorded(result.outcome(None, &policy())),
                    NotRecorded::BadResult(error)
                );
            }
        }
    }
}

#[test]
fn a_described_result_wins_over_the_exit_and_the_clock() {
    for exit in [
        Exit::Exited(ExitStatus::Code(0)),
        Exit::Exited(ExitStatus::Code(3)),
        Exit::Exited(ExitStatus::Signal(11)),
        Exit::KilledAtLimit,
        Exit::Cancelled,
        Exit::Unknown,
    ] {
        for phase in [None, Some(Phase::Loading), Some(Phase::Abandoned)] {
            let result = ProbeResult {
                exit,
                phase,
                ..described(not_alone(1))
            };
            let (row, retry) = recorded(result.outcome(None, &policy()));
            assert!(
                matches!(&row.status, Status::Listed(c) if c.notes.is_empty()),
                "{exit:?} {phase:?}"
            );
            assert!(!retry);
        }
    }
}

#[test]
fn a_described_failure_is_the_childs_word_not_a_crash() {
    let result = ProbeResult {
        exit: Exit::Exited(ExitStatus::Signal(11)),
        ..failed(not_alone(1), FailureKind::Refused)
    };
    let (row, retry) = recorded(result.outcome(None, &policy()));
    assert!(is_failed(&row));
    assert_eq!(failure(&row).kind, FailureKind::Refused);
    assert_eq!(failure(&row).message.as_deref(), Some("why"));
    assert!(!retry);
}

#[test]
fn an_unload_killed_at_the_limit_keeps_the_listing_with_a_hung_note() {
    let result = ProbeResult {
        phase: Some(Phase::Unloading),
        exit: Exit::KilledAtLimit,
        ..described(not_alone(1))
    };
    let (row, _) = recorded(result.outcome(None, &policy()));
    assert_eq!(notes(&row), [Note::UnloadHung { attempt: id(1) }]);
}

#[test]
fn an_unload_that_crashed_keeps_the_listing_with_a_crashed_note() {
    for status in [
        ExitStatus::Signal(11),
        ExitStatus::Code(1),
        ExitStatus::Code(0xC000_0005_u32.cast_signed()),
    ] {
        let result = ProbeResult {
            phase: Some(Phase::Unloading),
            exit: Exit::Exited(status),
            ..described(not_alone(1))
        };
        let (row, _) = recorded(result.outcome(None, &policy()));
        assert_eq!(
            notes(&row),
            [Note::UnloadCrashed { attempt: id(1) }],
            "{status:?}"
        );
    }
}

#[test]
fn an_unload_that_ended_cleanly_or_was_interrupted_has_no_note() {
    for exit in [
        Exit::Exited(ExitStatus::Code(0)),
        Exit::Exited(ExitStatus::Signal(15)),
        Exit::Cancelled,
        Exit::Unknown,
    ] {
        let result = ProbeResult {
            phase: Some(Phase::Unloading),
            exit,
            ..described(not_alone(1))
        };
        let (row, _) = recorded(result.outcome(None, &policy()));
        assert!(notes(&row).is_empty(), "{exit:?}");
    }
}

#[test]
fn an_unload_note_is_added_to_the_findings_own_notes() {
    let own = Note::UnloadHung { attempt: id(9) };
    let mut with_note = contents();
    with_note.notes.push(own.clone());
    let result = ProbeResult {
        phase: Some(Phase::Unloading),
        exit: Exit::KilledAtLimit,
        ..with_result(not_alone(1), Ok(with_note))
    };
    let (row, _) = recorded(result.outcome(None, &policy()));
    assert_eq!(notes(&row), [own, Note::UnloadHung { attempt: id(1) }]);
}

#[test]
fn a_cancelled_attempt_with_no_result_blames_nobody() {
    for phase in [
        None,
        Some(Phase::Loading),
        Some(Phase::Unloading),
        Some(Phase::Abandoned),
        Some(Phase::Expired),
    ] {
        let result = without_result(not_alone(1), phase, Exit::Cancelled);
        assert_eq!(
            not_recorded(result.outcome(None, &policy())),
            NotRecorded::Cancelled
        );
    }
}

#[test]
fn no_phase_file_means_the_probe_never_started_for_every_ending() {
    // 127: the shell's "command not found"; 0xC0000135: STATUS_DLL_NOT_FOUND; 0xC0000005: an access violation.
    for exit in [
        Exit::Exited(ExitStatus::Code(127)),
        Exit::Exited(ExitStatus::Code(0xC000_0135_u32.cast_signed())),
        Exit::Exited(ExitStatus::Code(0xC000_0005_u32.cast_signed())),
        Exit::Exited(ExitStatus::Signal(11)),
        Exit::KilledAtLimit,
        Exit::Unknown,
    ] {
        let result = without_result(not_alone(1), None, exit);
        assert_eq!(
            not_recorded(result.outcome(None, &policy())),
            NotRecorded::NeverStarted(exit)
        );
    }
}

#[test]
fn a_child_that_lost_its_parent_blames_nobody() {
    let result = without_result(
        not_alone(1),
        Some(Phase::Abandoned),
        Exit::Exited(ExitStatus::Signal(6)),
    );
    assert_eq!(
        not_recorded(result.outcome(None, &policy())),
        NotRecorded::Abandoned
    );
}

#[test]
fn an_expired_backstop_is_a_timeout_at_the_attempts_limit() {
    for exit in [Exit::Unknown, Exit::Exited(ExitStatus::Signal(6))] {
        let result = without_result(not_alone(1), Some(Phase::Expired), exit);
        assert_eq!(sighted(&result), FailureKind::TimedOut { limit: LIMIT });
    }
}

#[test]
fn a_killed_at_the_limit_load_is_a_timeout_at_the_attempts_limit() {
    assert_eq!(
        sighted(&timeout(not_alone(1))),
        FailureKind::TimedOut { limit: LIMIT }
    );
    let mut slow = alone(1);
    slow.limit = LIMIT * 2;
    assert_eq!(
        sighted(&timeout(slow)),
        FailureKind::TimedOut { limit: LIMIT * 2 }
    );
}

#[test]
fn a_load_nobody_watched_end_is_an_interruption_of_unknown_cause() {
    assert_eq!(
        sighted(&interrupted(not_alone(1))),
        FailureKind::Interrupted(Interruption::Unknown)
    );
}

#[test]
fn an_unload_whose_result_vanished_is_lost_not_blamed() {
    for exit in [
        Exit::Exited(ExitStatus::Code(0)),
        Exit::Exited(ExitStatus::Signal(11)),
        Exit::KilledAtLimit,
        Exit::Unknown,
    ] {
        let result = without_result(not_alone(1), Some(Phase::Unloading), exit);
        assert_eq!(
            not_recorded(result.outcome(None, &policy())),
            NotRecorded::ResultLost
        );
    }
}

fn exit_kind(status: ExitStatus) -> FailureKind {
    sighted(&without_result(
        not_alone(1),
        Some(Phase::Loading),
        Exit::Exited(status),
    ))
}

#[test]
fn signals_somebody_else_sends_are_interruptions() {
    // SIGHUP, SIGINT, SIGKILL, SIGTERM.
    for n in [1, 2, 9, 15] {
        assert_eq!(
            exit_kind(ExitStatus::Signal(n)),
            FailureKind::Interrupted(Interruption::Signal(n))
        );
    }
}

#[test]
fn every_other_signal_is_a_crash_of_the_plugins_process() {
    // QUIT, ILL, TRAP, ABRT, BUS, FPE, USR1, SEGV, USR2, PIPE, XCPU, SYS.
    for n in [3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 24, 31] {
        assert_eq!(
            exit_kind(ExitStatus::Signal(n)),
            FailureKind::Crashed(Crash::Signal(n))
        );
    }
}

#[test]
fn an_exit_code_is_a_crash_and_windows_ctrl_c_is_an_interruption() {
    assert_eq!(
        exit_kind(ExitStatus::Code(0)),
        FailureKind::Crashed(Crash::Exit(0))
    );
    assert_eq!(
        exit_kind(ExitStatus::Code(127)),
        FailureKind::Crashed(Crash::Exit(127))
    );
    let access_violation = 0xC000_0005_u32.cast_signed();
    assert_eq!(
        exit_kind(ExitStatus::Code(access_violation)),
        FailureKind::Crashed(Crash::Exit(access_violation))
    );
    // STATUS_CONTROL_C_EXIT.
    assert_eq!(
        exit_kind(ExitStatus::Code(0xC000_013A_u32.cast_signed())),
        FailureKind::Interrupted(Interruption::Signal(2))
    );
}

// ---- step two ----------------------------------------------------------------------------------------------

#[test]
fn the_outcome_names_the_file_and_the_attempt() {
    let outcome = crash(not_alone(5)).outcome(None, &policy());
    assert_eq!(outcome.path, file("a.clap").path);
    assert_eq!(outcome.attempt, id(5));
}

#[test]
fn a_described_file_is_listed_as_read_before_the_attempt() {
    let before = file_sized("a.clap", tutti_plugin_db::Format::Clap, 111);
    let result = described(attempt(3, &before, false));
    let (row, retry) = recorded(result.outcome(None, &policy()));
    assert_eq!(row.file, before);
    assert_eq!(row.started, ts(3));
    assert_eq!(row.attempt, id(3));
    assert_eq!(row.scanner, SCANNER_VERSION);
    assert!(matches!(row.status, Status::Listed(_)) && !retry);
}

#[test]
fn a_described_file_replaces_any_row_and_ends_the_streak() {
    let rows = fold(
        &[crash(not_alone(1)), crash(alone(2)), described(alone(3))],
        &policy(),
    );
    let (listed, retry) = &rows[2];
    assert!(notes(listed).is_empty() && !retry);

    // Also over a failure of another fingerprint, and over a listing with notes of its own.
    let other = failed(
        attempt(
            1,
            &file_sized("a.clap", tutti_plugin_db::Format::Clap, 1),
            false,
        ),
        FailureKind::Refused,
    );
    let (failed_row, _) = recorded(other.outcome(None, &policy()));
    let (relisted, _) = recorded(described(not_alone(2)).outcome(Some(&failed_row), &policy()));
    assert!(matches!(relisted.status, Status::Listed(_)));
}

#[test]
fn a_deterministic_failure_counts_its_attempts_per_kind() {
    let refused = |n| failed(not_alone(n), FailureKind::Refused);
    let rows = fold(&[refused(1), refused(2), refused(3)], &policy());
    let counted: Vec<u32> = rows.iter().map(|(row, _)| failure(row).attempts).collect();
    assert_eq!(counted, [1, 2, 3]);
    let last = failure(&rows[2].0);
    assert_eq!((last.first, last.last), (ts(1), ts(3)));
    assert_eq!(
        last.observations
            .iter()
            .map(|o| o.attempt)
            .collect::<Vec<_>>(),
        [id(1), id(2), id(3)]
    );
    assert!(rows.iter().all(|(row, retry)| is_failed(row) && !retry));
}

#[test]
fn a_different_kind_or_a_replaced_file_starts_the_count_over() {
    let (first, _) = recorded(failed(not_alone(1), FailureKind::Refused).outcome(None, &policy()));
    let (other_kind, _) = recorded(
        failed(not_alone(2), FailureKind::Io(IoKind::NotFound)).outcome(Some(&first), &policy()),
    );
    assert_eq!(failure(&other_kind).attempts, 1);
    assert_eq!(failure(&other_kind).first, ts(2));

    let replaced = file_sized("a.clap", tutti_plugin_db::Format::Clap, 9_999);
    let (again, _) = recorded(
        failed(attempt(3, &replaced, false), FailureKind::Refused).outcome(Some(&first), &policy()),
    );
    assert_eq!(failure(&again).attempts, 1);
    assert_eq!(failure(&again).first, ts(3));
}

#[test]
fn a_deterministic_failure_after_a_listing_is_a_failure_with_one_attempt() {
    let (listed, _) = recorded(described(not_alone(1)).outcome(None, &policy()));
    let (row, _) = recorded(
        failed(
            not_alone(2),
            FailureKind::Malformed(MalformedKind::Descriptor),
        )
        .outcome(Some(&listed), &policy()),
    );
    assert!(is_failed(&row));
    assert_eq!(failure(&row).attempts, 1);
}

#[test]
fn a_shared_crash_is_a_suspect_to_be_tried_alone() {
    let (row, retry) = recorded(crash(not_alone(1)).outcome(None, &policy()));
    assert!(is_suspected(&row) && retry);
    let f = failure(&row);
    assert_eq!(f.kind, FailureKind::Crashed(Crash::Signal(11)));
    assert_eq!((f.attempts, f.first, f.last), (1, ts(1), ts(1)));
    assert_eq!(f.observations.len(), 1);
    assert!(!f.observations[0].alone);
}

#[test]
fn two_alone_crashes_in_a_row_confirm() {
    let rows = fold(
        &[crash(not_alone(1)), crash(alone(2)), crash(alone(3))],
        &policy(),
    );
    assert!(is_suspected(&rows[0].0) && rows[0].1);
    assert!(is_suspected(&rows[1].0) && rows[1].1);
    let (confirmed, retry) = &rows[2];
    assert!(is_failed(confirmed) && !retry);
    let f = failure(confirmed);
    assert_eq!((f.attempts, f.first, f.last), (3, ts(1), ts(3)));
}

#[test]
fn the_first_sighting_alone_needs_one_more() {
    let rows = fold(&[crash(alone(1)), crash(alone(2))], &policy());
    assert!(is_suspected(&rows[0].0) && rows[0].1);
    assert!(is_failed(&rows[1].0));
}

#[test]
fn one_shared_and_one_alone_crash_do_not_confirm() {
    let rows = fold(&[crash(not_alone(1)), crash(alone(2))], &policy());
    assert!(is_suspected(&rows[1].0));
    assert!(rows[1].1, "one more alone attempt is owed");
}

#[test]
fn only_alone_attempts_confirm_however_many_shared_ones_crashed() {
    let rows = fold(
        &[
            crash(not_alone(1)),
            crash(not_alone(2)),
            crash(not_alone(3)),
        ],
        &Policy {
            max_suspect_attempts: 10,
            ..policy()
        },
    );
    assert!(rows.iter().all(|(row, retry)| is_suspected(row) && *retry));
}

#[test]
fn a_flaky_plugin_settles_listed() {
    // Crashes once, succeeds when tried alone.
    let rows = fold(&[crash(not_alone(1)), described(alone(2))], &policy());
    assert!(matches!(rows[1].0.status, Status::Listed(_)));
    // Crashes twice, then succeeds: still listed, with the streak gone.
    let rows = fold(
        &[crash(not_alone(1)), crash(alone(2)), described(alone(3))],
        &policy(),
    );
    assert!(notes(&rows[2].0).is_empty());
}

#[test]
fn a_success_between_two_alone_crashes_ends_the_streak() {
    let rows = fold(
        &[crash(alone(1)), described(alone(2)), crash(alone(3))],
        &policy(),
    );
    // Over the listing the crash is a note, not a failure: one alone crash is not two in a row.
    assert!(matches!(rows[2].0.status, Status::Listed(_)));
    assert_eq!(notes(&rows[2].0).len(), 1);
}

#[test]
fn a_slow_plugin_is_listed_when_tried_alone_with_room() {
    let slow_shared = timeout(not_alone(1));
    let mut room = alone(2);
    room.limit = LIMIT * 2;
    let rows = fold(&[slow_shared, described(room)], &policy());
    assert!(is_suspected(&rows[0].0) && rows[0].1);
    assert!(matches!(rows[1].0.status, Status::Listed(_)));
}

#[test]
fn a_plugin_too_slow_even_alone_fails_at_the_limit_it_was_given() {
    let mut a = alone(2);
    a.limit = LIMIT * 2;
    let mut b = alone(3);
    b.limit = LIMIT * 2;
    let rows = fold(&[timeout(not_alone(1)), timeout(a), timeout(b)], &policy());
    assert!(is_failed(&rows[2].0));
    assert_eq!(
        failure(&rows[2].0).kind,
        FailureKind::TimedOut { limit: LIMIT * 2 }
    );
}

#[test]
fn a_crash_and_a_timeout_do_not_confirm_each_other() {
    let rows = fold(&[crash(alone(1)), timeout(alone(2))], &policy());
    assert!(is_suspected(&rows[1].0));
}

#[test]
fn alternating_classes_never_confirm_and_attempts_rise_to_the_cap() {
    let rows = fold(
        &[
            crash(not_alone(1)),
            timeout(alone(2)),
            crash(alone(3)),
            timeout(alone(4)),
            crash(alone(5)),
            timeout(alone(6)),
        ],
        &policy(),
    );
    assert!(rows.iter().all(|(row, _)| is_suspected(row)));
    let attempts: Vec<u32> = rows.iter().map(|(row, _)| failure(row).attempts).collect();
    assert_eq!(attempts, [1, 2, 3, 4, 5, 6]);
    // Tried alone again while below `max_suspect_attempts` (4), never after.
    let retry: Vec<bool> = rows.iter().map(|(_, retry)| *retry).collect();
    assert_eq!(retry, [true, true, true, false, false, false]);
}

#[test]
fn an_interruption_is_tried_alone_once_and_never_confirmed() {
    let rows = fold(
        &[interrupted(not_alone(1)), interrupted(alone(2))],
        &policy(),
    );
    assert!(is_suspected(&rows[0].0) && rows[0].1);
    assert!(is_suspected(&rows[1].0) && !rows[1].1);

    let many: Vec<ProbeResult> = (1..=12).map(|n| interrupted(alone(n))).collect();
    let rows = fold(&many, &policy());
    assert!(rows.iter().all(|(row, _)| is_suspected(row)));
    assert_eq!(failure(&rows[11].0).attempts, 12);
}

#[test]
fn the_observations_kept_are_capped_at_the_latest() {
    let many: Vec<ProbeResult> = (1..=12).map(|n| interrupted(alone(n))).collect();
    let rows = fold(&many, &policy());
    let observations = &failure(&rows[11].0).observations;
    assert_eq!(observations.len(), 8);
    assert_eq!(observations[0].attempt, id(5));
    assert_eq!(observations[7].attempt, id(12));
}

#[test]
fn the_cap_grows_with_a_policy_that_asks_for_more() {
    let wide = Policy {
        confirmations: 20,
        max_suspect_attempts: 30,
        ..policy()
    };
    let many: Vec<ProbeResult> = (1..=25).map(|n| crash(alone(n))).collect();
    let rows = fold(&many, &wide);
    assert!(is_suspected(&rows[18].0), "19 alone crashes are not 20");
    assert!(is_failed(&rows[19].0), "the 20th confirms");
}

#[test]
fn no_policy_blames_a_shared_sighting() {
    // Confirmations of 0 are read as 1: a crash that was not alone is a suspect whatever the policy says.
    let eager = Policy {
        confirmations: 0,
        ..policy()
    };
    let rows = fold(&[crash(not_alone(1)), crash(alone(2))], &eager);
    assert!(is_suspected(&rows[0].0) && rows[0].1);
    assert!(is_failed(&rows[1].0), "one alone crash confirms at 1");
    let (row, _) = recorded(interrupted(not_alone(3)).outcome(None, &eager));
    assert!(is_suspected(&row));
}

#[test]
fn no_policy_asks_for_more_confirmations_than_attempts_can_give() {
    // 5 alone crashes asked of 4 attempts, the first of them shared: read as the 3 that fit.
    let greedy = Policy {
        confirmations: 5,
        max_suspect_attempts: 4,
        ..policy()
    };
    let rows = fold(
        &[
            crash(not_alone(1)),
            crash(alone(2)),
            crash(alone(3)),
            crash(alone(4)),
        ],
        &greedy,
    );
    assert!(
        rows[..3]
            .iter()
            .all(|(row, retry)| is_suspected(row) && *retry)
    );
    assert!(is_failed(&rows[3].0));
}

#[test]
fn a_suspect_on_a_listing_of_the_same_file_keeps_the_listing_with_a_note() {
    let (listed, _) = recorded(described(not_alone(1)).outcome(None, &policy()));
    let (row, retry) = recorded(crash(not_alone(2)).outcome(Some(&listed), &policy()));
    assert!(retry);
    assert_eq!(row.attempt, id(1), "the listing is kept as it was");
    let Status::Listed(kept) = &row.status else {
        panic!("expected a listing")
    };
    assert_eq!(kept.plugins, contents().plugins);
    let [Note::Suspect(observations)] = kept.notes.as_slice() else {
        panic!("one suspect note")
    };
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].attempt, id(2));
}

#[test]
fn a_streak_on_a_listing_confirms_to_a_failure_and_keeps_its_other_notes() {
    let rows = fold(
        &[
            described(not_alone(1)),
            crash(not_alone(2)),
            crash(alone(3)),
            crash(alone(4)),
        ],
        &policy(),
    );
    assert!(matches!(rows[1].0.status, Status::Listed(_)));
    assert!(matches!(rows[2].0.status, Status::Listed(_)) && rows[2].1);
    assert!(is_failed(&rows[3].0) && !rows[3].1);
    assert_eq!(
        failure(&rows[3].0).first,
        ts(1),
        "the listing's attempt was the first at this fingerprint"
    );

    let result = ProbeResult {
        phase: Some(Phase::Unloading),
        exit: Exit::KilledAtLimit,
        ..described(not_alone(1))
    };
    let (hung, _) = recorded(result.outcome(None, &policy()));
    let (row, _) = recorded(crash(not_alone(2)).outcome(Some(&hung), &policy()));
    assert_eq!(notes(&row).len(), 2);
    assert!(notes(&row).contains(&Note::UnloadHung { attempt: id(1) }));
}

#[test]
fn a_suspect_on_a_listing_of_another_file_replaces_it() {
    let before = file_sized("a.clap", tutti_plugin_db::Format::Clap, 1);
    let (listed, _) = recorded(described(attempt(1, &before, false)).outcome(None, &policy()));
    let (row, retry) = recorded(crash(not_alone(2)).outcome(Some(&listed), &policy()));
    assert!(is_suspected(&row) && retry);
    assert_eq!(failure(&row).attempts, 1);
    assert_eq!(failure(&row).first, ts(2));
}

#[test]
fn a_streak_on_another_fingerprint_does_not_carry() {
    let before = file_sized("a.clap", tutti_plugin_db::Format::Clap, 1);
    let (old, _) = recorded(crash(attempt(1, &before, true)).outcome(None, &policy()));
    let (row, _) = recorded(crash(alone(2)).outcome(Some(&old), &policy()));
    assert!(is_suspected(&row), "one alone crash of the new file is one");
    assert_eq!(failure(&row).attempts, 1);
}

#[test]
fn the_same_attempt_folded_twice_is_the_identity() {
    // Each kind of row, replayed as a recovery does after the app was killed between save and cleanup.
    let cases: Vec<Vec<ProbeResult>> = vec![
        vec![described(not_alone(1))],
        vec![failed(not_alone(1), FailureKind::Refused)],
        vec![crash(not_alone(1))],
        vec![crash(not_alone(1)), crash(alone(2))],
        vec![crash(not_alone(1)), crash(alone(2)), crash(alone(3))],
        vec![described(not_alone(1)), crash(not_alone(2))],
        vec![ProbeResult {
            phase: Some(Phase::Unloading),
            exit: Exit::KilledAtLimit,
            ..described(not_alone(1))
        }],
    ];
    for results in cases {
        let rows = fold(&results, &policy());
        let (last, _) = rows.last().unwrap();
        let again = results.last().unwrap().outcome(Some(last), &policy());
        let (replayed, retry) = recorded(again);
        assert_eq!(&replayed, last, "{results:?}");
        assert!(!retry);
    }
}

#[test]
fn an_attempt_already_in_the_row_is_the_identity_even_an_earlier_one() {
    let rows = fold(&[crash(not_alone(1)), crash(alone(2))], &policy());
    let (row, _) = &rows[1];
    let (replayed, _) = recorded(crash(not_alone(1)).outcome(Some(row), &policy()));
    assert_eq!(&replayed, row);
}

#[test]
fn an_unrecorded_outcome_leaves_the_row_alone() {
    let (row, _) = recorded(crash(not_alone(1)).outcome(None, &policy()));
    for result in [
        without_result(not_alone(2), None, Exit::Unknown),
        without_result(not_alone(2), Some(Phase::Loading), Exit::Cancelled),
    ] {
        assert!(result.outcome(Some(&row), &policy()).result.is_err());
    }
}

// ---- a replay of an attempt the row has moved past -------------------------------------------------------------

#[test]
fn an_older_success_does_not_overwrite_a_newer_failure() {
    let (listed, _) = recorded(described(not_alone(1)).outcome(None, &policy()));
    let (failed_row, _) =
        recorded(failed(not_alone(2), FailureKind::Refused).outcome(Some(&listed), &policy()));
    assert!(is_failed(&failed_row));
    let (replayed, retry) = recorded(described(not_alone(1)).outcome(Some(&failed_row), &policy()));
    assert_eq!(replayed, failed_row);
    assert!(!retry);
}

#[test]
fn an_older_crash_does_not_leave_a_note_on_a_newer_listing() {
    let rows = fold(&[crash(not_alone(1)), described(alone(2))], &policy());
    let (listed, _) = &rows[1];
    assert!(notes(listed).is_empty());
    let (replayed, retry) = recorded(crash(not_alone(1)).outcome(Some(listed), &policy()));
    assert_eq!(&replayed, listed);
    assert!(!retry);
}

#[test]
fn an_older_attempt_is_older_than_the_observations_of_a_kept_listing() {
    // The listing keeps the start of the attempt that listed it; the later observations are its newest evidence.
    let rows = fold(&[described(not_alone(1)), crash(not_alone(5))], &policy());
    let (kept, _) = &rows[1];
    assert_eq!(kept.started, ts(1));
    let (replayed, _) = recorded(crash(not_alone(3)).outcome(Some(kept), &policy()));
    assert_eq!(&replayed, kept);
    // A newer one is folded.
    let (folded, _) = recorded(crash(alone(6)).outcome(Some(kept), &policy()));
    assert_ne!(&folded, kept);
}

#[test]
fn a_later_attempt_is_folded_as_before() {
    let rows = fold(&[crash(not_alone(1)), crash(alone(2))], &policy());
    assert_eq!(failure(&rows[1].0).attempts, 2);
}

#[test]
fn an_expired_child_that_delivered_is_noted_as_hung_and_an_abandoned_one_is_not() {
    for (phase, exit, note) in [
        (Phase::Expired, Exit::Unknown, true),
        (Phase::Expired, Exit::Exited(ExitStatus::Signal(6)), true),
        (Phase::Abandoned, Exit::Unknown, false),
        (Phase::Abandoned, Exit::Exited(ExitStatus::Signal(6)), false),
    ] {
        let result = ProbeResult {
            phase: Some(phase),
            exit,
            ..described(not_alone(1))
        };
        let (row, _) = recorded(result.outcome(None, &policy()));
        let expected: &[Note] = if note {
            &[Note::UnloadHung { attempt: id(1) }]
        } else {
            &[]
        };
        assert_eq!(notes(&row), expected, "{phase:?} {exit:?}");
    }
}
