//! `SentinelDir`: opening, the input an attempt starts with, and the lock a holder takes.

use std::fs::{self, OpenOptions, TryLockError};
use std::io;

use tutti_plugin_db::Lane;
use tutti_plugin_scan::{OpenError, SentinelDir, WireError};

use super::{LIMIT, fixture};
use crate::support::{file, ts};

#[test]
fn open_makes_the_directory_and_its_tmp_and_leaves_no_scratch_behind() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a").join("sentinel");
    SentinelDir::open(&path).unwrap();
    assert!(path.join("tmp").is_dir());
    assert_eq!(fs::read_dir(&path).unwrap().count(), 1, "only tmp");
    assert_eq!(fs::read_dir(path.join("tmp")).unwrap().count(), 0);
}

#[test]
fn open_again_over_a_live_directory_works() {
    let fx = fixture();
    let (_attempt, _sentinel) = fx.arm(&file("a.clap"), 1, Lane::Shared);
    SentinelDir::open(&fx.path).unwrap();
}

#[test]
fn open_refuses_a_path_that_is_a_file() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("plain");
    fs::write(&path, b"x").unwrap();
    assert!(matches!(SentinelDir::open(&path), Err(OpenError::Io(_))));
}

#[test]
fn an_open_error_keeps_its_cause() {
    use std::error::Error;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("plain");
    fs::write(&path, b"x").unwrap();
    let error = SentinelDir::open(&path).unwrap_err();
    assert!(error.source().is_some());
}

#[test]
fn a_new_attempt_is_read_back_whole() {
    let fx = fixture();
    let f = file("a.clap");
    let attempt = fx
        .dir
        .new_attempt(&f, ts(7), Lane::Alone, LIMIT * 2)
        .unwrap();
    assert_eq!(attempt.file, f);
    assert_eq!(
        (attempt.started, attempt.lane, attempt.limit),
        (ts(7), Lane::Alone, LIMIT * 2)
    );
    assert_eq!(fx.dir.read_attempt(attempt.id).unwrap(), attempt);
    assert_eq!(fx.extensions(), ["input"]);
}

#[test]
fn every_attempt_has_an_id_of_its_own() {
    let fx = fixture();
    let f = file("a.clap");
    let mut ids: Vec<_> = (0..20)
        .map(|_| {
            fx.dir
                .new_attempt(&f, ts(1), Lane::Shared, LIMIT)
                .unwrap()
                .id
        })
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 20);
    assert_eq!(fx.extensions().len(), 20);
}

#[test]
fn an_input_that_is_missing_is_not_found() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(&file("a.clap"), ts(1), Lane::Shared, LIMIT)
        .unwrap();
    fs::remove_file(fx.file(&attempt, "input")).unwrap();
    let error = fx.dir.read_attempt(attempt.id).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[test]
fn an_input_that_does_not_decode_is_invalid_data_with_the_wire_error_as_its_source() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(&file("a.clap"), ts(1), Lane::Shared, LIMIT)
        .unwrap();
    fs::write(fx.file(&attempt, "input"), b"not a frame at all").unwrap();
    let error = fx.dir.read_attempt(attempt.id).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let wire = error.get_ref().and_then(|e| e.downcast_ref::<WireError>());
    assert_eq!(wire, Some(&WireError::Corrupt));
}

#[test]
fn an_input_of_another_attempt_is_not_this_ones() {
    let fx = fixture();
    let first = fx
        .dir
        .new_attempt(&file("a.clap"), ts(1), Lane::Shared, LIMIT)
        .unwrap();
    let second = fx
        .dir
        .new_attempt(&file("b.clap"), ts(2), Lane::Shared, LIMIT)
        .unwrap();
    fs::copy(fx.file(&second, "input"), fx.file(&first, "input")).unwrap();
    let error = fx.dir.read_attempt(first.id).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

/// Whether the lock file of `attempt` is held: a fresh handle is refused.
fn held(fx: &super::Fixture, attempt: &tutti_plugin_scan::Attempt) -> bool {
    let handle = OpenOptions::new()
        .read(true)
        .write(true)
        .open(fx.file(attempt, "lock"))
        .unwrap();
    match handle.try_lock() {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(error)) => panic!("{error}"),
    }
}

#[test]
fn a_published_lock_is_held_and_nothing_is_left_in_tmp() {
    let fx = fixture();
    let (attempt, sentinel) = fx.arm(&file("a.clap"), 1, Lane::Shared);
    assert!(held(&fx, &attempt));
    assert_eq!(fs::read_dir(fx.path.join("tmp")).unwrap().count(), 0);
    assert_eq!(fx.extensions(), ["input", "lock"]);
    drop(sentinel);
}

#[test]
fn dropping_the_sentinel_frees_the_lock_and_leaves_the_files() {
    let fx = fixture();
    let (attempt, sentinel) = fx.arm(&file("a.clap"), 1, Lane::Shared);
    sentinel.mark_loading().unwrap();
    drop(sentinel);
    assert!(!held(&fx, &attempt));
    assert_eq!(fx.extensions(), ["input", "lock", "state"]);
}

#[test]
fn an_attempt_is_locked_once() {
    let fx = fixture();
    let (attempt, _sentinel) = fx.arm(&file("a.clap"), 1, Lane::Shared);
    let error = fx.dir.lock(&attempt).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fx.extensions(), ["input", "lock"]);
}

#[test]
fn a_lock_never_replaces_a_file_that_is_there() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(&file("a.clap"), ts(1), Lane::Shared, LIMIT)
        .unwrap();
    // Another holder's published lock, or anything else at the name.
    fs::write(fx.file(&attempt, "lock"), b"theirs").unwrap();
    let error = fx.dir.lock(&attempt).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(fx.file(&attempt, "lock")).unwrap(), b"theirs");
    assert_eq!(fs::read_dir(fx.path.join("tmp")).unwrap().count(), 0);
}

#[test]
fn no_unlocked_lock_is_ever_visible_while_attempts_are_armed() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let fx = fixture();
    let done = AtomicBool::new(false);
    let f = file("a.clap");
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let mut seen = 0;
            // One more pass after the arming ends, so every lock is looked at at least once.
            loop {
                let stop = done.load(Ordering::SeqCst);
                for entry in fs::read_dir(&fx.path).unwrap() {
                    let path = entry.unwrap().path();
                    if path.extension().is_some_and(|ext| ext == "lock") {
                        let handle = OpenOptions::new()
                            .read(true)
                            .write(true)
                            .open(&path)
                            .unwrap();
                        assert!(
                            matches!(handle.try_lock(), Err(TryLockError::WouldBlock)),
                            "{} is visible and not held",
                            path.display()
                        );
                        seen += 1;
                    }
                }
                if stop {
                    return seen;
                }
            }
        });
        let held: Vec<_> = (0..200).map(|n| fx.arm(&f, n, Lane::Shared)).collect();
        done.store(true, Ordering::SeqCst);
        assert!(
            watcher.join().unwrap() >= 200,
            "the last pass saw every lock"
        );
        drop(held);
    });
}

#[test]
fn a_lock_is_the_attempts_own() {
    let fx = fixture();
    let f = file("a.clap");
    let (first, _a) = fx.arm(&f, 1, Lane::Shared);
    let (second, _b) = fx.arm(&f, 2, Lane::Shared);
    assert!(held(&fx, &first) && held(&fx, &second));
}

#[test]
fn marking_an_attempt_cancelled_twice_is_once() {
    let fx = fixture();
    let attempt = fx
        .dir
        .new_attempt(&file("a.clap"), ts(1), Lane::Shared, LIMIT)
        .unwrap();
    fx.dir.mark_cancelled(attempt.id).unwrap();
    fx.dir.mark_cancelled(attempt.id).unwrap();
    assert_eq!(fx.extensions(), ["cancel", "input"]);
}

#[test]
fn a_sentinel_removes_every_file_of_its_attempt_and_no_other() {
    let fx = fixture();
    let f = file("a.clap");
    let (mine, sentinel) = fx.arm(&f, 1, Lane::Shared);
    let (other, _other_sentinel) = fx.arm(&f, 2, Lane::Shared);
    sentinel.mark_loading().unwrap();
    sentinel.write_result(&super::described()).unwrap();
    sentinel.mark_unloading().unwrap();
    fx.dir.mark_cancelled(mine.id).unwrap();
    assert_eq!(fx.extensions().len(), 5 + 2);
    sentinel.remove().unwrap();
    assert!(!fx.file(&mine, "lock").exists());
    assert_eq!(fx.extensions(), ["input", "lock"]);
    assert!(fx.file(&other, "lock").exists());
}
