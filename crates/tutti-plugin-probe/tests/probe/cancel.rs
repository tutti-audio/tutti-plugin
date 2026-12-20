//! A sweep that is cancelled or dropped, and a parent that dies, leave evidence that blames nobody.

use std::io;
use std::process::{Command, Stdio};

use tutti_plugin_db::{Database, Lane};
use tutti_plugin_scan::{Ended, Policy, Unrecorded, now, recover};

use crate::support::{CHILD, Tree, attempts, fixture, formats, lock_is_held, until};

/// A file the test never makes: a child that waits for it waits until it is killed.
fn never(fx: &crate::support::Fixture) -> String {
    format!("wait-for-file({})", fx.path("never").display())
}

#[test]
fn cancel_from_another_thread_gives_up_on_every_probe_and_blames_nobody() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(2);
        let tree = Tree::new(fx.folder.path());
        let waiting = never(&fx);
        let plugins: Vec<_> = (0..3)
            .map(|n| tree.fault(format, &format!("w{n}"), &waiting))
            .collect();

        let sweep = fx.prober.sweep(plugins.iter().map(|plugin| plugin.item()));
        let canceller = sweep.canceller();
        let cancelling = std::thread::spawn({
            let dir = fx.dir.clone();
            move || {
                // Two children run; the third file is waiting for room.
                until("two children", || {
                    attempts(&dir)
                        .iter()
                        .filter(|a| lock_is_held(&dir, a.id))
                        .count()
                        == 2
                });
                canceller.cancel();
            }
        });
        let probes: Vec<_> = sweep.collect();
        cancelling.join().unwrap();

        assert_eq!(probes.len(), 3);
        let ended: Vec<Ended> = probes.iter().map(|p| p.ended).collect();
        assert_eq!(
            ended.iter().filter(|e| **e == Ended::Cancelled).count(),
            2,
            "{ended:?}"
        );
        assert_eq!(ended.iter().filter(|e| **e == Ended::Unknown).count(), 1);
        for probed in &probes {
            assert_eq!(probed.pending.result, Err(Unrecorded::Cancelled));
            assert!(probed.reaper.is_none());
        }
        // The parent's marker is the evidence. Each result holds its attempt's lock; once they are let go every
        // lock is free, so no child is left holding one.
        assert_eq!(fx.attempts_with("cancel").len(), 2);
        drop(probes);
        assert!(
            fx.attempts_with("lock")
                .iter()
                .all(|id| fx.lock_is_free(*id))
        );

        // The next start reads the same: cancelled, no row.
        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        assert!(recovered.unreadable.is_empty());
        assert_eq!(recovered.pending.len(), 2);
        for pending in &recovered.pending {
            assert_eq!(pending.result, Err(Unrecorded::Cancelled));
        }
    }
}

#[test]
fn cancel_after_the_sweep_ended_does_nothing() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).test_plugin(format, "own");
        let mut sweep = fx.prober.sweep(vec![plugin.item()]);
        let canceller = sweep.canceller();
        let probed = sweep.next().unwrap();
        probed.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(sweep.next().is_none());
        canceller.cancel();
        canceller.clone().cancel();
        assert!(sweep.next().is_none());
        assert!(fx.extensions().is_empty());
    }
}

#[test]
fn cancel_before_the_first_result_yields_every_file_cancelled() {
    for format in formats() {
        let fx = fixture();
        let tree = Tree::new(fx.folder.path());
        let plugins: Vec<_> = (0..2)
            .map(|n| tree.fault(format, &format!("p{n}"), "ok"))
            .collect();
        let sweep = fx.prober.sweep(plugins.iter().map(|plugin| plugin.item()));
        sweep.canceller().cancel();
        let probes: Vec<_> = sweep.collect();
        assert_eq!(probes.len(), 2);
        for probed in &probes {
            assert_eq!(probed.pending.result, Err(Unrecorded::Cancelled));
            assert_eq!(probed.ended, Ended::Unknown);
        }
        // Nothing was started: not a file in the directory.
        assert!(fx.extensions().is_empty());
    }
}

#[test]
fn dropping_a_sweep_mid_run_writes_the_same_evidence_and_frees_every_lock() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(2);
        let tree = Tree::new(fx.folder.path());
        let waits = tree.fault(format, "waits", &never(&fx));
        let done = tree.test_plugin(format, "done");

        let mut sweep = fx.prober.sweep(vec![waits.item(), done.item()]);
        // The file that behaves ends while the other waits.
        let first = sweep.next().unwrap();
        assert_eq!(first.pending.path, done.file.path);
        first.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        let running = attempts(&fx.dir);
        assert_eq!(running.len(), 1);

        drop(sweep);
        // Asserted once `drop` has returned, not by how long it took.
        assert_eq!(fx.attempts_with("cancel"), [running[0].id]);
        assert!(fx.lock_is_free(running[0].id));

        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = &recovered.pending[..] else {
            panic!("{:?}", recovered.pending)
        };
        assert_eq!(pending.result, Err(Unrecorded::Cancelled));
    }
}

#[test]
fn a_parent_that_vanishes_leaves_an_abandoned_attempt_that_blames_nobody() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).fault(format, "waits", &never(&fx));
        // This test is the parent: it makes the attempt, starts the child on it with a pipe, and dies.
        let attempt = fx
            .dir
            .new_attempt(&plugin.file, now(), Lane::Shared, fx.prober.limits.timeout)
            .unwrap();
        let mut child = Command::new(CHILD)
            .arg("--dir")
            .arg(fx.dir.path())
            .arg("--id")
            .arg(attempt.id.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        until("the child in the plugin", || {
            lock_is_held(&fx.dir, attempt.id)
        });
        // The parent vanishes: its end of the pipe closes.
        drop(child.stdin.take());
        let status = reaped(&mut child).unwrap();
        assert!(!status.success());

        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = &recovered.pending[..] else {
            panic!("{:?}", recovered.pending)
        };
        assert_eq!(pending.result, Err(Unrecorded::Abandoned));
    }
}

/// Waits for the child, which ends by itself once its parent is gone.
fn reaped(child: &mut std::process::Child) -> io::Result<std::process::ExitStatus> {
    child.wait()
}

#[cfg(unix)]
#[test]
fn a_probe_whose_lock_a_forked_copy_keeps_is_read_without_a_sentinel_to_delete() {
    use std::fs;

    /// Releases the forked copy when the test ends, whatever way it ends.
    struct Release(std::path::PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, b"");
        }
    }

    for format in formats() {
        let fx = fixture();
        let release = Release(fx.path("release"));
        let plugin = Tree::new(fx.folder.path()).fault(
            format,
            "lingers",
            &format!("fork-and-linger({})", release.0.display()),
        );

        let probed = fx.prober.probe(plugin.item());
        let id = probed.pending.attempt;
        assert!(probed.pending.result.is_ok());
        // The child delivered and exited, but its forked copy holds the lock: the parent could not take it, so
        // there is no sentinel for the commit to delete.
        probed.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(lock_is_held(&fx.dir, id));
        assert_eq!(fx.extensions(), ["input", "lock", "result", "state"]);

        fs::write(&release.0, b"").unwrap();
        until("the forked copy to end", || fx.lock_is_free(id));
        // A later recovery finishes the job.
        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = <[_; 1]>::try_from(recovered.pending).unwrap();
        pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(fx.extensions().is_empty());
    }
}
