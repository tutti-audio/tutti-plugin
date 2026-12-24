//! A `Probes` that is cancelled or dropped, and a parent that dies, leave evidence that blames nobody.

use crate::Task;
use std::io;
use std::process::{Command, Stdio};

use crate::{Exit, NotRecorded, Policy, now, recover};
use tutti_plugin_db::Database;

use crate::probes::tests::support::{Tree, attempts, child, fixture, formats, is_locked, until};

/// A file the test never makes: a child that waits for it waits until it is killed.
fn never(fx: &crate::probes::tests::support::Fixture) -> String {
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

        let probes = fx
            .prober
            .probe_all(plugins.iter().map(|plugin| plugin.item()));
        let cancel_handle = fx.prober.cancel.clone();
        let cancelling = std::thread::spawn({
            let dir = fx.dir.clone();
            move || {
                // Two children run; the third file is waiting for room.
                until("two children", || {
                    attempts(&dir)
                        .iter()
                        .filter(|a| is_locked(&dir, a.id))
                        .count()
                        == 2
                });
                cancel_handle.cancel();
            }
        });
        let probes: Vec<_> = probes.collect();
        cancelling.join().unwrap();

        assert_eq!(probes.len(), 3);
        let exit: Vec<Exit> = probes.iter().map(|p| p.exit).collect();
        assert_eq!(
            exit.iter().filter(|e| **e == Exit::Cancelled).count(),
            2,
            "{exit:?}"
        );
        assert_eq!(exit.iter().filter(|e| **e == Exit::Unknown).count(), 1);
        for output in &probes {
            assert_eq!(output.pending.outcome().result, Err(NotRecorded::Cancelled));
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

        // The next start reads the same: cancelled, no record.
        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        assert!(recovered.unreadable.is_empty());
        assert_eq!(recovered.pending.len(), 2);
        for pending in &recovered.pending {
            assert_eq!(pending.outcome().result, Err(NotRecorded::Cancelled));
        }
    }
}

#[test]
fn cancel_after_the_iterator_ended_does_nothing() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).test_plugin(format, "own");
        let mut probes = fx.prober.probe_all(vec![plugin.item()]);
        let cancel_handle = fx.prober.cancel.clone();
        let output = probes.next().unwrap();
        output.pending.commit().unwrap();
        assert!(probes.next().is_none());
        cancel_handle.cancel();
        cancel_handle.clone().cancel();
        assert!(probes.next().is_none());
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
        let probes = fx
            .prober
            .probe_all(plugins.iter().map(|plugin| plugin.item()));
        fx.prober.cancel.clone().cancel();
        let probes: Vec<_> = probes.collect();
        assert_eq!(probes.len(), 2);
        for output in &probes {
            assert_eq!(output.pending.outcome().result, Err(NotRecorded::Cancelled));
            assert_eq!(output.exit, Exit::Unknown);
        }
        // Nothing was started: not a file in the directory.
        assert!(fx.extensions().is_empty());
    }
}

#[test]
fn dropping_the_iterator_mid_run_writes_the_same_evidence_and_frees_every_lock() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(2);
        let tree = Tree::new(fx.folder.path());
        let waits = tree.fault(format, "waits", &never(&fx));
        let done = tree.test_plugin(format, "done");

        let mut probes = fx.prober.probe_all(vec![waits.item(), done.item()]);
        // The file that behaves ends while the other waits.
        let first = probes.next().unwrap();
        assert_eq!(first.pending.outcome().path, done.file.path);
        first.pending.commit().unwrap();
        let running = attempts(&fx.dir);
        assert_eq!(running.len(), 1);
        // Recovery leaves an attempt with no lock yet alone, so the child is let as far as its lock.
        until("the child in the plugin", || {
            is_locked(&fx.dir, running[0].id)
        });

        drop(probes);
        // Asserted once `drop` has returned, not by how long it took.
        assert_eq!(fx.attempts_with("cancel"), [running[0].id]);
        assert!(fx.lock_is_free(running[0].id));

        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = &recovered.pending[..] else {
            panic!("{:?}", recovered.pending)
        };
        assert_eq!(pending.outcome().result, Err(NotRecorded::Cancelled));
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
            .new_attempt(
                Task::Describe(plugin.file.clone()),
                now(),
                false,
                fx.prober.limits.timeout,
            )
            .unwrap();
        let mut child = Command::new(child())
            .arg("--tutti-plugin-scan")
            .arg("--dir")
            .arg(fx.dir.path())
            .arg("--id")
            .arg(attempt.id.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        until("the child in the plugin", || is_locked(&fx.dir, attempt.id));
        // The parent vanishes: its end of the pipe closes.
        drop(child.stdin.take());
        let status = reaped(&mut child).unwrap();
        assert!(!status.success());

        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = &recovered.pending[..] else {
            panic!("{:?}", recovered.pending)
        };
        assert_eq!(pending.outcome().result, Err(NotRecorded::Abandoned));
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

    use crate::probes::tests::support::probe_one;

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

        let output = probe_one(&fx.prober, plugin.item());
        let id = output.pending.outcome().attempt;
        assert!(output.pending.outcome().result.is_ok());
        // The child delivered and exited, but its forked copy holds the lock: the parent could not take it, so
        // there is no sentinel for the commit to delete.
        output.pending.commit().unwrap();
        assert!(is_locked(&fx.dir, id));
        assert_eq!(fx.extensions(), ["input", "lock", "result", "state"]);

        fs::write(&release.0, b"").unwrap();
        until("the forked copy to end", || fx.lock_is_free(id));
        // A later recovery finishes the job.
        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = <[_; 1]>::try_from(recovered.pending).unwrap();
        pending.commit().unwrap();
        assert!(fx.extensions().is_empty());
    }
}
