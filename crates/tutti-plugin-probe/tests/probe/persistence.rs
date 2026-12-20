//! What a result leaves on disk until the app has saved it, and what a second app instance may take.

use std::fs;
use std::time::Duration;

use tutti_plugin_db::{Change, Database, Status};
use tutti_plugin_scan::{Exit, NotRecorded, Policy, now, recover};

use crate::support::{Tree, commit, fixture, formats, recorded, until};

#[test]
fn results_arrive_in_the_order_the_probes_end() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(2);
        let tree = Tree::new(fx.folder.path());
        let (gate_a, gate_b) = (fx.path("a.go"), fx.path("b.go"));
        let a = tree.fault(format, "a", &format!("wait-for-file({})", gate_a.display()));
        let b = tree.fault(format, "b", &format!("wait-for-file({})", gate_b.display()));

        let mut probes = fx.prober.probe_all(vec![a.item(), b.item()]);
        // The second file's child is released first, so its result comes first.
        fs::write(&gate_b, b"").unwrap();
        let first = probes.next().unwrap();
        assert_eq!(first.pending.path, b.file.path);
        first.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        fs::write(&gate_a, b"").unwrap();
        let second = probes.next().unwrap();
        assert_eq!(second.pending.path, a.file.path);
        second.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(probes.next().is_none());
    }
}

#[test]
fn a_result_not_committed_is_adopted_by_the_next_recovery_as_the_identity() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).test_plugin(format, "own");
        let output = fx.prober.probe(plugin.item());
        let outcome = (*output.pending).clone();
        let mut database = Database::new();
        database
            .apply(Change::Put(recorded(&outcome).0.clone()))
            .unwrap();
        // The app saved the row and died before it committed.
        drop(output);
        assert_eq!(fx.extensions(), ["input", "lock", "result", "state"]);

        let recovered = recover(&fx.dir, now(), &database, &Policy::default());
        assert!(recovered.unreadable.is_empty());
        let [pending] = &recovered.pending[..] else {
            panic!("{:?}", recovered.pending)
        };
        assert_eq!(pending.attempt, outcome.attempt);
        // The row it makes is the row the database has: folding the attempt again changes nothing.
        assert_eq!(
            recorded(pending).0,
            database.get(&plugin.file.path).unwrap()
        );
        let [pending] = <[_; 1]>::try_from(recovered.pending).unwrap();
        pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(fx.extensions().is_empty());
    }
}

#[test]
fn a_result_the_parent_holds_cannot_be_adopted_by_a_second_instance() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).test_plugin(format, "own");
        let output = fx.prober.probe(plugin.item());
        let policy = Policy::default();

        // The child is gone and its result is on disk, but the parent took the lock before it read.
        let recovered = recover(&fx.dir, now(), &Database::new(), &policy);
        assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());
        assert_eq!(fx.extensions(), ["input", "lock", "result", "state"]);

        let mut database = Database::new();
        commit(&mut database, output);
        assert!(fx.extensions().is_empty());
        let recovered = recover(&fx.dir, now(), &database, &policy);
        assert!(recovered.pending.is_empty() && recovered.unreadable.is_empty());
    }
}

#[test]
fn a_child_the_os_has_not_given_back_is_a_child_handle_and_leaves_its_sentinel() {
    for format in formats() {
        let mut fx = fixture();
        fx.limited(Duration::from_secs(1), 1);
        // No room at all after the kill: the child counts as not given back, whenever the OS gives it.
        fx.prober.limits.kill_timeout = Duration::ZERO;
        let plugin = Tree::new(fx.folder.path()).fault(format, "hangs", "hang");

        let output = fx.prober.probe(plugin.item());
        assert_eq!(output.exit, Exit::KilledAtLimit);
        let child_handle = output.child_handle.unwrap();
        // The child may still write its state: nothing is deleted by a commit.
        output.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(fx.extensions().contains(&"input".to_owned()));
        // The child was killed at the limit, so the status the OS gives back is not a success.
        assert!(!child_handle.wait().unwrap().success());
        assert!(
            fx.attempts_with("lock")
                .iter()
                .all(|id| fx.lock_is_free(*id))
        );

        let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
        assert_eq!(recovered.pending.len(), 1);
    }
}

#[test]
fn a_cancelled_probe_whose_child_is_not_given_back_is_a_child_handle_too() {
    for format in formats() {
        let mut fx = fixture();
        fx.prober.limits.kill_timeout = Duration::ZERO;
        let gate = fx.path("never");
        let plugin = Tree::new(fx.folder.path()).fault(
            format,
            "waits",
            &format!("wait-for-file({})", gate.display()),
        );

        let mut probes = fx.prober.probe_all(vec![plugin.item()]);
        let cancel_handle = probes.cancel_handle();
        let dir = fx.dir.clone();
        let cancelling = std::thread::spawn(move || {
            until("the child's lock", || {
                crate::support::attempts(&dir)
                    .iter()
                    .any(|a| crate::support::lock_is_held(&dir, a.id))
            });
            cancel_handle.cancel();
        });
        let output = probes.next().unwrap();
        cancelling.join().unwrap();
        assert_eq!(output.exit, Exit::Cancelled);
        assert!(matches!(output.pending.result, Err(NotRecorded::Cancelled)));
        let child_handle = output.child_handle.unwrap();
        // Nothing is deleted: the child may still be writing.
        output.pending.commit(|_| Ok::<(), ()>(())).unwrap();
        assert!(fx.extensions().contains(&"cancel".to_owned()));
        child_handle.wait().unwrap();
        assert!(probes.next().is_none());
    }
}

#[test]
fn a_row_that_asks_to_be_confirmed_is_the_pendings_own() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(fx.folder.path()).fault(format, "crasher", "exit(3)");
        let output = fx.prober.probe(plugin.item());
        let (row, retry_alone) = recorded(&output.pending);
        assert!(retry_alone);
        assert!(matches!(row.status, Status::Suspected(_)));
        // `probe` confirms nothing: there is one attempt, and the sentinel is the app's to commit.
        assert_eq!(fx.attempts_with("input").len(), 1);
        output.pending.commit(|_| Ok::<(), ()>(())).unwrap();
    }
}

#[test]
fn two_iterators_over_one_directory_and_a_recovery_among_them_settle_every_file() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(2);
        let tree = Tree::new(fx.folder.path());
        let lists: Vec<Vec<_>> = ["x", "y"]
            .iter()
            .map(|prefix| {
                (0..4)
                    .map(|n| tree.test_plugin(format, &format!("{prefix}{n}")))
                    .collect()
            })
            .collect();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let database = std::sync::Mutex::new(Database::new());
        std::thread::scope(|scope| {
            // A second app instance recovers all the while, and never keeps what it finds.
            let recovering = scope.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    let recovered = recover(&fx.dir, now(), &Database::new(), &Policy::default());
                    assert!(
                        recovered.unreadable.is_empty(),
                        "{:?}",
                        recovered.unreadable
                    );
                    drop(recovered);
                }
            });
            let probe_runs: Vec<_> = lists
                .iter()
                .map(|list| {
                    let items = list.iter().map(|plugin| plugin.item()).collect::<Vec<_>>();
                    let prober = fx.prober.clone();
                    scope.spawn(|| {
                        let prober = prober;
                        for output in prober.probe_all(items) {
                            assert!(matches!(
                                recorded(&output.pending).0.status,
                                Status::Listed(_)
                            ));
                            commit(&mut database.lock().unwrap(), output);
                        }
                    })
                })
                .collect();
            for probes in probe_runs {
                probes.join().unwrap();
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            recovering.join().unwrap();
        });
        assert_eq!(database.lock().unwrap().len(), 8);
        // Whatever the recovery's claims kept a `Probes` from deleting, a last recovery finishes.
        let database = database.into_inner().unwrap();
        let recovered = recover(&fx.dir, now(), &database, &Policy::default());
        for pending in recovered.pending {
            pending.commit(|_| Ok::<(), ()>(())).unwrap();
        }
        assert!(fx.extensions().is_empty());
    }
}
