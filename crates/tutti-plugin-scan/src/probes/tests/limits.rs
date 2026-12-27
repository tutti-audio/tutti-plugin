//! The limits are enforced on children that are still running, and the waiter threads end with their `Probes`.

use crate::Task;
use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{Exit, Policy, now, recover};
use tutti_plugin_db::{Database, FailureKind, Status};

use crate::probes::tests::support::{
    Tree, child, commit, fixture, formats, is_locked, recorded, until,
};

#[test]
fn a_child_that_exited_while_the_app_was_away_is_a_result_and_never_killed_at_a_limit() {
    // The formats side by side: each waits for the limit to pass.
    let run = |format| {
        let mut fx = fixture();
        fx.parallel(2);
        // Long enough that the first phase never meets it on a slow machine; the second waits for it to pass.
        let limit = Duration::from_secs(20);
        fx.limited(limit, 1);
        let tree = Tree::new(fx.folder.path());
        let (gate_a, gate_b) = (fx.path("a.go"), fx.path("b.go"));
        let a = tree.fault(format, "a", &format!("wait-for-file({})", gate_a.display()));
        let b = tree.fault(format, "b", &format!("wait-for-file({})", gate_b.display()));

        let started = Instant::now();
        let mut probes = fx.prober.probe_all(vec![a.item(), b.item()]);
        let releasing = std::thread::scope(|scope| {
            let dir = fx.dir.clone();
            let releasing = scope.spawn(move || {
                until("both children in their plugins", || {
                    crate::probes::tests::support::attempts(&dir)
                        .iter()
                        .filter(|attempt| is_locked(&dir, attempt.id))
                        .count()
                        == 2
                });
                fs::write(&gate_b, b"").unwrap();
            });
            let first = probes.next().unwrap();
            releasing.join().unwrap();
            first
        });
        assert_eq!(releasing.pending.outcome().path, b.file.path);
        let mut database = Database::new();
        commit(&mut database, releasing);

        // The app is away: the first child ends, and the second's limit passes before anybody asks for its result.
        fs::write(&gate_a, b"").unwrap();
        until("the first child to end and the limit to pass", || {
            fx.attempts_with("lock")
                .iter()
                .all(|id| fx.lock_is_free(*id))
                && started.elapsed() > limit + Duration::from_millis(200)
        });
        let second = probes.next().unwrap();
        assert_eq!(second.pending.outcome().path, a.file.path);
        assert!(
            matches!(second.exit, Exit::Exited(status) if status == crate::ExitStatus::Code(0)),
            "{:?}",
            second.exit
        );
        assert!(matches!(
            recorded(second.pending.outcome()).0.status,
            Status::Listed(_)
        ));
        commit(&mut database, second);
        assert!(probes.next().is_none());
    };
    std::thread::scope(|scope| {
        for format in formats() {
            scope.spawn(move || run(format));
        }
    });
}

/// The child by hand, as `a_parent_that_vanishes…` starts it, with a limit of zero so that its backstop (the limit
/// twice, and five seconds) is the five seconds, and with the parent's pipe left open.
#[test]
fn a_child_whose_parent_never_ends_it_ends_itself_at_its_backstop_and_says_it_timed_out() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).fault(
            format,
            "waits",
            &format!("wait-for-file({})", fx.path("never").display()),
        );
        let attempt = fx
            .dir
            .new_attempt(
                Task::Describe(plugin.file.clone()),
                now(),
                false,
                Duration::ZERO,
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
        // The pipe stays open (`wait` would close the child's own handle of it): only the backstop can end the child.
        let pipe = child.stdin.take();
        let status = child.wait().unwrap();
        assert!(!status.success());
        drop(pipe);

        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        let [pending] = &recovered.pending[..] else {
            panic!("{:?}", recovered.pending)
        };
        let (record, _) = recorded(pending.outcome());
        assert!(
            matches!(
                &record.status,
                Status::Suspected(failure) | Status::Failed(failure)
                    if failure.kind == FailureKind::TimedOut { limit: Duration::ZERO }
            ),
            "{:?}",
            record.status
        );
    }
}

/// The names of this process's threads that are still running, on a system that lists them. A thread whose join has
/// returned may stay listed for an instant as a zombie, which is not running.
#[cfg(target_os = "linux")]
fn thread_names() -> Vec<String> {
    fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|task| fs::read_to_string(task.ok()?.path().join("comm")).ok())
        .map(|name| name.trim().to_owned())
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn a_dropped_iterator_has_joined_the_waiter_of_every_child_the_os_gave_back() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(2);
        let tree = Tree::new(fx.folder.path());
        let waiting = format!("wait-for-file({})", fx.path("never").display());
        for round in 0..4 {
            let quick = tree.test_plugin(format, &format!("quick{round}"));
            let stuck = tree.fault(format, &format!("stuck{round}"), &waiting);
            let mut probes = fx.prober.probe_all(vec![quick.item(), stuck.item()]);
            // The quick plugin ends first, with the other child running in its plugin.
            let first = probes.next().unwrap();
            assert_eq!(first.pending.outcome().path, quick.file.path);
            drop(first);
            drop(probes);
            // A joined thread stays listed for an instant while the kernel finishes it, so this waits for the list
            // to settle. The join itself is not observable from outside without a seam: this fails if a waiter is
            // left running for good, as a child killed by the drop would leave it were it not waited for.
            until("the waiter threads to be gone", || {
                thread_names()
                    .iter()
                    .all(|name| !name.starts_with("tp-wait-"))
            });
        }
    }
}
