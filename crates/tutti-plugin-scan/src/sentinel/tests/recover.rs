//! `recover` over directories built the way a dead process leaves them.

use crate::Task;
use std::fs::{self, File, OpenOptions};
use std::time::{Duration, UNIX_EPOCH};

use crate::rules::Reason;
use crate::{Exit, FrameError, NotRecorded, Policy, UnreadableKind, recover, scan_jobs};
use tutti_plugin_db::{
    Contents, Database, DiffEntry, FailureKind, Interruption, Note, SearchResult, Status,
};

use super::{Fixture, described, fixture, only};
use crate::test_support::{
    abs, clap_id, contents, failure, file, file_sized, is_failed, is_suspected, not_recorded,
    notes, recorded, ts,
};

fn empty() -> Database {
    Database::new()
}

/// What the one pending result of the directory recorded, with whether to retry alone.
fn record_of(fx: &Fixture, db: &Database) -> (tutti_plugin_db::FileRecord, bool) {
    let pending = only(fx.recover(db));
    recorded(pending.outcome().clone())
}

fn why_of(fx: &Fixture) -> NotRecorded {
    let pending = only(fx.recover(&empty()));
    not_recorded(pending.outcome().clone())
}

// ---- a child that died --------------------------------------------------------------------------------------

#[test]
fn a_child_that_died_while_loading_is_an_interrupted_suspect_with_the_armed_file_and_time() {
    let fx = fixture();
    let f = file("a.clap");
    let (attempt, sentinel) = fx.lock_attempt(&f, 5, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let (record, retry) = record_of(&fx, &empty());
    assert!(is_suspected(&record) && retry);
    assert_eq!(
        failure(&record).kind,
        FailureKind::Interrupted(Interruption::Unknown)
    );
    assert_eq!(record.file, f);
    assert_eq!((record.started, record.attempt), (ts(5), attempt.id));
}

#[test]
fn a_file_replaced_after_arming_is_probed_again_and_an_unchanged_one_is_suspect() {
    let fx = fixture();
    let armed = file("a.clap");
    let (_attempt, sentinel) = fx.lock_attempt(&armed, 5, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let (record, _) = record_of(&fx, &empty());
    let mut db = Database::new();
    db.insert(record).unwrap();

    let search = |files| SearchResult {
        files,
        skipped: Vec::new(),
        folders: vec![abs("")],
    };
    // The fingerprint the record holds is the one read before the attempt, so a replaced file differs from it.
    let replaced = file_sized("a.clap", tutti_plugin_db::Format::Clap, 9_999);
    let entries = search(vec![replaced]).diff(&db);
    assert!(matches!(entries[0], DiffEntry::Changed { .. }));
    let picked: Vec<_> = scan_jobs(&entries, &Policy::default())
        .map(|i| (i.reason, i.alone))
        .collect();
    assert_eq!(picked, [(Reason::Changed, false)]);

    let entries = search(vec![armed]).diff(&db);
    assert!(matches!(entries[0], DiffEntry::Unchanged { .. }));
    let picked: Vec<_> = scan_jobs(&entries, &Policy::default())
        .map(|i| (i.reason, i.alone))
        .collect();
    assert_eq!(picked, [(Reason::Suspect, true)]);
}

#[test]
fn a_child_that_died_while_unloading_with_no_result_blames_nobody() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.mark_unloading().unwrap();
    drop(sentinel);
    assert_eq!(why_of(&fx), NotRecorded::ResultLost);
}

#[test]
fn a_child_that_died_after_writing_its_result_is_listed() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    sentinel.mark_unloading().unwrap();
    drop(sentinel);
    let (record, retry) = record_of(&fx, &empty());
    assert!(matches!(&record.status, Status::Listed(c) if *c == contents()));
    assert!(!retry);
}

#[test]
fn a_result_beside_the_loading_phase_or_no_phase_is_adopted_too() {
    for phased in [true, false] {
        let fx = fixture();
        let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
        if phased {
            sentinel.mark_loading().unwrap();
        }
        sentinel.write_result(&described()).unwrap();
        drop(sentinel);
        let (record, _) = record_of(&fx, &empty());
        assert!(
            matches!(record.status, Status::Listed(_)),
            "phased: {phased}"
        );
    }
}

#[test]
fn a_failed_description_is_recorded_as_the_child_said_it() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel
        .write_result::<tutti_plugin_db::Contents>(&Err(crate::DescribeError {
            kind: FailureKind::Refused,
            message: Some("no".to_owned()),
        }))
        .unwrap();
    drop(sentinel);
    let (record, _) = record_of(&fx, &empty());
    assert!(is_failed(&record));
    assert_eq!(failure(&record).message.as_deref(), Some("no"));
}

#[test]
fn a_child_that_never_recorded_a_phase_never_ran_plugin_code() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    drop(sentinel);
    assert_eq!(why_of(&fx), NotRecorded::NeverStarted(Exit::Unknown));
}

#[test]
fn a_cancel_marker_beside_loading_settles_cancelled() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    fx.dir.mark_cancelled(attempt.id).unwrap();
    assert_eq!(why_of(&fx), NotRecorded::Cancelled);
}

#[test]
fn a_cancel_marker_wins_over_a_missing_phase() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    drop(sentinel);
    fx.dir.mark_cancelled(attempt.id).unwrap();
    assert_eq!(why_of(&fx), NotRecorded::Cancelled);
}

#[test]
fn a_cancel_marker_does_not_hide_a_delivered_result() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    drop(sentinel);
    fx.dir.mark_cancelled(attempt.id).unwrap();
    let (record, _) = record_of(&fx, &empty());
    assert!(matches!(record.status, Status::Listed(_)));
}

#[test]
fn an_unload_that_was_killed_is_a_listing_that_recovery_cannot_blame() {
    // The parent's kill is the only way an unload ends at the limit, and recovery never saw a process: no note.
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    sentinel.mark_unloading().unwrap();
    drop(sentinel);
    let (record, _) = record_of(&fx, &empty());
    assert!(notes(&record).is_empty());
}

#[test]
fn an_alone_attempt_that_died_counts_as_alone() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, true);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let (record, _) = record_of(&fx, &empty());
    assert!(failure(&record).observations[0].alone);
}

// ---- what cannot be read -----------------------------------------------------------------------------------

/// Flips one bit of the frame's build id, as another build's frame would differ.
fn from_another_build(path: &std::path::Path) {
    let mut bytes = fs::read(path).unwrap();
    bytes[4] ^= 1;
    fs::write(path, bytes).unwrap();
}

#[test]
fn an_input_of_another_build_is_reported_and_kept() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    from_another_build(&fx.file(&attempt, "input"));
    let before = fx.extensions();
    let recovered = fx.recover(&empty());
    assert!(recovered.pending.is_empty());
    assert_eq!(recovered.unreadable.len(), 1);
    assert_eq!(recovered.unreadable[0].id, Some(attempt.id));
    assert_eq!(
        recovered.unreadable[0].kind,
        UnreadableKind::Input(FrameError::BuildMismatch)
    );
    assert_eq!(fx.extensions(), before, "nothing is deleted");
    assert!(
        recovered.unreadable[0]
            .to_string()
            .contains(&attempt.id.to_string())
    );
}

#[test]
fn an_unreadable_input_is_kept_until_the_app_removes_it_and_then_is_gone() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    fs::write(fx.file(&attempt, "input"), b"junk").unwrap();
    for _ in 0..2 {
        let recovered = fx.recover(&empty());
        assert_eq!(recovered.unreadable.len(), 1, "reported on every recovery");
    }
    let recovered = fx.recover(&empty());
    fx.dir.remove_unreadable(&recovered.unreadable[0]).unwrap();
    assert_eq!(fx.extensions(), Vec::<String>::new());
    let again = fx.recover(&empty());
    assert!(again.pending.is_empty() && again.unreadable.is_empty());
}

#[test]
fn a_result_of_another_build_is_a_bad_result_and_blames_nobody() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    drop(sentinel);
    from_another_build(&fx.file(&attempt, "result"));
    assert_eq!(
        why_of(&fx),
        NotRecorded::BadResult(FrameError::BuildMismatch)
    );
}

#[test]
fn a_truncated_result_is_a_bad_result() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    drop(sentinel);
    let bytes = fs::read(fx.file(&attempt, "result")).unwrap();
    fs::write(fx.file(&attempt, "result"), &bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(why_of(&fx), NotRecorded::BadResult(FrameError::Truncated));
}

#[test]
fn a_state_that_holds_no_phase_is_reported_and_kept() {
    for junk in [&b"\x09"[..], b"", b"\x01\x01"] {
        let fx = fixture();
        let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
        sentinel.mark_loading().unwrap();
        drop(sentinel);
        fs::write(fx.file(&attempt, "state"), junk).unwrap();
        let recovered = fx.recover(&empty());
        assert!(recovered.pending.is_empty());
        assert_eq!(recovered.unreadable.len(), 1);
        assert_eq!(recovered.unreadable[0].kind, UnreadableKind::State);
        assert!(fx.file(&attempt, "state").exists());
    }
}

#[test]
fn a_file_that_is_not_an_attempts_is_never_touched() {
    let fx = fixture();
    for name in [
        "notes.txt",
        "0123.lock",
        "ABCDEF0123456789ABCDEF0123456789.lock",
        "x.input",
    ] {
        fs::write(fx.path.join(name), b"mine").unwrap();
    }
    let long_ago = UNIX_EPOCH + Duration::from_secs(1_000);
    for name in ["notes.txt", "0123.lock"] {
        let file = OpenOptions::new()
            .write(true)
            .open(fx.path.join(name))
            .unwrap();
        file.set_modified(long_ago).unwrap();
    }
    let recovered = recover(&fx.dir, ts(10_000_000), &empty(), &Policy::default());
    assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());
    assert_eq!(fx.extensions().len(), 4);
}

// ---- a holder that lives -------------------------------------------------------------------------------------

#[test]
fn a_file_still_locked_is_skipped_even_after_the_state_was_replaced() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    let before = fx.extensions();
    for step in 0..3 {
        match step {
            0 => sentinel.mark_loading().unwrap(),
            1 => sentinel.write_result(&described()).unwrap(),
            _ => sentinel.mark_unloading().unwrap(),
        }
        let recovered = fx.recover(&empty());
        assert!(
            recovered.pending.is_empty() && recovered.unreadable.is_empty(),
            "step {step}"
        );
    }
    assert_ne!(fx.extensions(), before);
    // Its holder gone, the same attempt is stale.
    drop(sentinel);
    let (record, _) = record_of(&fx, &empty());
    assert!(matches!(record.status, Status::Listed(_)));
}

#[test]
fn a_second_recovery_skips_what_the_first_still_holds() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let first = fx.recover(&empty());
    assert_eq!(first.pending.len(), 1);
    let second = fx.recover(&empty());
    assert!(second.pending.is_empty() && second.unreadable.is_empty());
    drop(first);
    assert_eq!(
        fx.recover(&empty()).pending.len(),
        1,
        "released with the pending"
    );
}

// ---- folding ------------------------------------------------------------------------------------------------

#[test]
fn an_attempt_the_db_already_holds_is_adopted_as_the_identity() {
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    // The app saved the record and was killed before it deleted the sentinel.
    let (record, _) = record_of(&fx, &empty());
    let mut db = Database::new();
    db.insert(record.clone()).unwrap();
    let (again, retry) = record_of(&fx, &db);
    assert_eq!(again, record);
    assert!(!retry);
}

#[test]
fn two_stale_attempts_at_one_file_fold_in_the_order_they_started() {
    let fx = fixture();
    let f = file("a.clap");
    // Armed in the reverse of the order they started in.
    let (later, sentinel) = fx.lock_attempt(&f, 9, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let (earlier, sentinel) = fx.lock_attempt(&f, 3, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);

    let recovered = fx.recover(&empty());
    assert!(recovered.unreadable.is_empty());
    let ids: Vec<_> = recovered
        .pending
        .iter()
        .map(|p| p.outcome().attempt)
        .collect();
    assert_eq!(ids, [earlier.id, later.id]);
    let (first, _) = recorded(recovered.pending[0].outcome().clone());
    let (second, _) = recorded(recovered.pending[1].outcome().clone());
    assert_eq!(failure(&first).attempts, 1);
    // The second is folded against the first's record, not against the db's nothing.
    assert_eq!(failure(&second).attempts, 2);
    assert_eq!(failure(&second).first, ts(3));
    let observations: Vec<_> = failure(&second)
        .observations
        .iter()
        .map(|o| o.attempt)
        .collect();
    assert_eq!(observations, [earlier.id, later.id]);
}

#[test]
fn attempts_at_different_files_do_not_share_a_record() {
    let fx = fixture();
    for (name, started) in [("a.clap", 1), ("b.clap", 2)] {
        let (_attempt, sentinel) = fx.lock_attempt(&file(name), started, false);
        sentinel.mark_loading().unwrap();
        drop(sentinel);
    }
    let recovered = fx.recover(&empty());
    for pending in &recovered.pending {
        let (record, _) = recorded(pending.outcome().clone());
        assert_eq!(failure(&record).attempts, 1);
    }
}

#[test]
fn recovery_does_not_apply_a_retry_alone() {
    // A suspect found here is only a record: the next scan's `scan_jobs` plans the re-probe.
    let fx = fixture();
    let (_attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let pending = only(fx.recover(&empty()));
    assert!(matches!(pending.outcome().result, Ok(ref record) if record.retry_alone));
}

#[test]
fn a_listing_with_a_note_of_a_streak_survives_a_recovered_suspect() {
    let fx = fixture();
    let f = file("a.clap");
    let (_listed, sentinel) = fx.lock_attempt(&f, 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    drop(sentinel);
    let first = only(fx.recover(&empty()));
    let (listed, _) = recorded(first.outcome().clone());
    let mut db = Database::new();
    db.insert(listed).unwrap();
    first.commit().unwrap();

    let (_attempt, sentinel) = fx.lock_attempt(&f, 2, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    let (record, _) = record_of(&fx, &db);
    let Status::Listed(Contents { notes, .. }) = &record.status else {
        panic!("the listing is kept")
    };
    assert!(matches!(notes.as_slice(), [Note::Suspect(observations)] if observations.len() == 1));
}

// ---- deletion order and orphans ------------------------------------------------------------------------------

/// A directory with every file of one finished attempt, its holder gone.
fn finished(fx: &Fixture) -> crate::Attempt {
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&described()).unwrap();
    sentinel.mark_unloading().unwrap();
    fx.dir.mark_cancelled(attempt.id).unwrap();
    drop(sentinel);
    attempt
}

#[test]
fn a_deletion_cut_short_at_any_point_is_finished_by_the_next_recovery() {
    // The documented order: input first, then result, state, cancel, and the lock last.
    let order = ["input", "result", "state", "cancel"];
    for deleted in 0..=order.len() {
        let fx = fixture();
        let attempt = finished(&fx);
        for extension in &order[..deleted] {
            fs::remove_file(fx.file(&attempt, extension)).unwrap();
        }
        assert!(
            fx.file(&attempt, "lock").exists(),
            "the lock is deleted last"
        );
        let recovered = fx.recover(&empty());
        assert!(recovered.unreadable.is_empty(), "after {deleted} deletions");
        if deleted == 0 {
            // Nothing was deleted: the attempt is adopted, and it says what the child delivered.
            let pending = only(recovered);
            let (record, _) = recorded(pending.outcome().clone());
            assert!(matches!(record.status, Status::Listed(_)));
        } else {
            // With the input gone the attempt was saved: recovery deletes what is left and folds nothing, so no
            // leftover state is read as a crash.
            assert!(recovered.pending.is_empty(), "after {deleted} deletions");
            assert_eq!(
                fx.extensions(),
                Vec::<String>::new(),
                "after {deleted} deletions"
            );
        }
    }
}

/// Sets the modification time of `path` to `secs` after the epoch.
fn touch(path: &std::path::Path, secs: u64) {
    let file = OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn a_file_with_no_lock_is_deleted_only_when_more_than_an_hour_old() {
    const HOUR: i64 = 60 * 60;
    for (age, deleted) in [(HOUR - 1, false), (HOUR, false), (HOUR + 1, true)] {
        let fx = fixture();
        let attempt = fx
            .dir
            .new_attempt(Task::Describe(file("a.clap")), ts(1), false, super::LIMIT)
            .unwrap();
        // The attempt has no lock: the child never started.
        touch(&fx.file(&attempt, "input"), 1_000_000);
        let now = ts(1_000_000 + age);
        let recovered = recover(&fx.dir, now, &empty(), &Policy::default());
        assert!(recovered.pending.is_empty());
        assert_eq!(fx.file(&attempt, "input").exists(), !deleted, "age {age}");
    }
}

#[test]
fn a_file_beside_a_lock_is_not_an_orphan_however_old() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    for extension in ["input", "state", "lock"] {
        touch(&fx.file(&attempt, extension), 1_000);
    }
    let recovered = recover(&fx.dir, ts(100_000_000), &empty(), &Policy::default());
    assert_eq!(recovered.pending.len(), 1);
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
}

#[test]
fn what_a_dead_process_left_in_tmp_is_deleted_when_old_and_kept_when_young() {
    let fx = fixture();
    let old = fx.path.join("tmp").join("old.lock");
    let young = fx.path.join("tmp").join("young.lock");
    File::create(&old).unwrap();
    File::create(&young).unwrap();
    touch(&old, 1_000);
    touch(&young, 1_000_000);
    let now = ts(1_000_000 + 60);
    let recovered = recover(&fx.dir, now, &empty(), &Policy::default());
    assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());
    assert!(!old.exists());
    assert!(young.exists());
}

#[test]
fn an_unreadable_directory_is_reported_as_such() {
    let fx = fixture();
    fs::remove_dir_all(&fx.path).unwrap();
    let recovered = fx.recover(&empty());
    assert!(recovered.pending.is_empty());
    assert_eq!(recovered.unreadable.len(), 1);
    assert_eq!(recovered.unreadable[0].id, None);
    assert!(matches!(
        recovered.unreadable[0].kind,
        UnreadableKind::Directory(_)
    ));
    // And removing it is nothing to do.
    fx.dir.remove_unreadable(&recovered.unreadable[0]).unwrap();
}

#[test]
fn a_cut_short_deletion_that_fails_is_retried_by_the_next_recovery() {
    let fx = fixture();
    let (attempt, sentinel) = fx.lock_attempt(&file("a.clap"), 1, false);
    drop(sentinel);
    // No input: the attempt was saved and only its cleanup is left. A folder stands where the result was.
    std::fs::remove_file(fx.file(&attempt, "input")).unwrap();
    let result = fx.file(&attempt, "result");
    std::fs::create_dir(&result).unwrap();
    let recovered = fx.recover(&empty());
    assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());
    assert_eq!(fx.extensions(), ["lock"]);
    assert!(result.is_dir());

    std::fs::remove_dir(&result).unwrap();
    let recovered = fx.recover(&empty());
    assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());
    assert_eq!(fx.extensions(), [""; 0]);
}

/// The app died while a child listed presets: the attempt says nothing the database holds, so it is deleted and
/// blames nobody.
#[test]
fn a_list_of_presets_that_was_interrupted_is_deleted_and_not_recorded() {
    let fx = fixture();
    let crawl = crate::Crawl {
        plugin: clap_id("a"),
        file: Some(file("a.clap")),
        files: 1,
        depth: 1,
        presets: 1,
        bytes: 1,
    };
    let attempt = fx
        .dir
        .new_attempt(Task::ListPresets(crawl), ts(1), true, super::LIMIT)
        .unwrap();
    let sentinel = fx.dir.lock(&attempt).unwrap();
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    assert!(fx.recover(&empty()).pending.is_empty());
    assert_eq!(fx.extensions(), Vec::<String>::new());
}
