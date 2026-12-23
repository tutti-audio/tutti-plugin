//! A suspect is probed again alone until it is confirmed or it clears.

use std::fs;
use std::time::Duration;

use tutti_plugin_db::{Crash, FailureKind, Status};

use crate::probes::tests::support::{
    Tree, attempts, commit, fixture, formats, lock_is_held, recorded, until,
};

#[test]
fn a_crasher_among_others_is_suspected_first_then_failed_by_probes_alone() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(4);
        let tree = Tree::new(fx.folder.path());
        let crasher = tree.fault(format, "crasher", "segfault");
        let good: Vec<_> = (0..3)
            .map(|n| tree.fault(format, &format!("good{n}"), "ok"))
            .collect();
        let items = std::iter::once(&crasher)
            .chain(&good)
            .map(|plugin| plugin.item())
            .collect::<Vec<_>>();

        let mut database = tutti_plugin_db::Database::new();
        let mut crasher_records = Vec::new();
        let mut listed = 0;
        for output in fx.prober.probe_all(items) {
            if output.pending.outcome().path == crasher.file.path {
                crasher_records.push(recorded(output.pending.outcome()).0.clone());
            } else {
                listed += 1;
            }
            commit(&mut database, output);
        }
        assert_eq!(listed, 3);
        let blamed: Vec<_> = crasher_records
            .iter()
            .map(|record| matches!(record.status, Status::Failed(_)))
            .collect();
        // One launch among the others and two alone: a suspect, a suspect, and then the blame.
        assert_eq!(blamed, [false, false, true], "{crasher_records:?}");
        let Status::Failed(failure) = &database.get(&crasher.file.path).unwrap().status else {
            panic!("{:?}", database.get(&crasher.file.path))
        };
        assert!(matches!(
            failure.kind,
            FailureKind::Crashed(Crash::Signal(_) | Crash::Exit(_))
        ));
        let alone: Vec<bool> = failure
            .observations
            .iter()
            .map(|observations| observations.alone)
            .collect();
        assert_eq!(alone, [false, true, true]);
        assert!(fx.extensions().is_empty());
    }
}

#[test]
fn the_first_sighting_is_in_the_apps_hands_before_the_confirming_probe_starts() {
    for format in formats() {
        let fx = fixture();
        let tree = Tree::new(fx.folder.path());
        let plugin = tree.fault(format, "crasher", "segfault");

        let mut database = tutti_plugin_db::Database::new();
        let mut probes = fx.prober.probe_all(vec![plugin.item()]);
        let first = probes.next().unwrap();
        // Only the first attempt has a sentinel: the confirming probe has not been made.
        assert_eq!(fx.attempts_with("input"), [first.pending.outcome().attempt]);
        commit(&mut database, first);
        let second = probes.next().unwrap();
        let (record, _) = recorded(second.pending.outcome());
        assert_eq!(record.attempt, second.pending.outcome().attempt);
        assert!(
            matches!(&record.status, Status::Suspected(failure) if failure.observations.len() == 2)
        );
        commit(&mut database, second);
    }
}

#[test]
fn a_plugin_that_crashes_once_ends_listed() {
    for format in formats() {
        let fx = fixture();
        let tree = Tree::new(fx.folder.path());
        let plugin = tree.fault(format, "flaky", "segfault");

        let mut database = tutti_plugin_db::Database::new();
        let mut probes = fx.prober.probe_all(vec![plugin.item()]);
        let first = probes.next().unwrap();
        assert!(matches!(
            recorded(first.pending.outcome()).0.status,
            Status::Suspected(_)
        ));
        commit(&mut database, first);
        // The plugin is mended before the confirming probe starts.
        plugin.mode("ok");
        commit(&mut database, probes.next().unwrap());
        assert!(probes.next().is_none());
        assert!(matches!(
            database.get(&plugin.file.path).unwrap().status,
            Status::Listed(_)
        ));
    }
}

#[test]
fn a_plugin_slower_than_the_limit_and_faster_than_the_room_alone_ends_listed() {
    for format in formats() {
        let mut fx = fixture();
        // The limit among others is under the plugin's sleep; the limit alone has a great deal more.
        fx.limited(Duration::from_secs(1), 60);
        let tree = Tree::new(fx.folder.path());
        let plugin = tree.fault(format, "slow", "slow(2500)");

        let mut database = tutti_plugin_db::Database::new();
        let mut probes = fx.prober.probe_all(vec![plugin.item()]);
        let first = probes.next().unwrap();
        let (record, retry_alone) = recorded(first.pending.outcome());
        assert!(retry_alone);
        assert!(matches!(
            &record.status,
            Status::Suspected(failure)
                if failure.kind == FailureKind::TimedOut { limit: Duration::from_secs(1) }
        ));
        commit(&mut database, first);
        commit(&mut database, probes.next().unwrap());
        assert!(probes.next().is_none());
        assert!(matches!(
            database.get(&plugin.file.path).unwrap().status,
            Status::Listed(_)
        ));
    }
}

#[test]
fn a_file_alone_starts_only_when_nothing_else_runs_and_holds_the_rest_back() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(4);
        let tree = Tree::new(fx.folder.path());
        let (first_gate, alone_gate) = (fx.path("first.go"), fx.path("alone.go"));
        let wait = |gate: &std::path::Path| format!("wait-for-file({})", gate.display());
        let first = tree.fault(format, "first", &wait(&first_gate));
        let alone = tree.fault(format, "alone", &wait(&alone_gate));
        let later = tree.fault(format, "later", "ok");

        let observer = std::thread::spawn({
            let dir = fx.dir.clone();
            let (first, alone, later) = (
                first.file.path.clone(),
                alone.file.path.clone(),
                later.file.path.clone(),
            );
            move || {
                // The first file runs, and neither the file alone nor the one behind it has been made an attempt.
                until("the first file's child", || {
                    attempts(&dir)
                        .iter()
                        .any(|a| a.file.path == first && lock_is_held(&dir, a.id))
                });
                assert_eq!(attempts(&dir).len(), 1);
                fs::write(&first_gate, b"").unwrap();
                // The file alone runs, and nothing else does: every other attempt's lock is free.
                until("the child of the file alone", || {
                    attempts(&dir)
                        .iter()
                        .any(|a| a.file.path == alone && lock_is_held(&dir, a.id))
                });
                for attempt in attempts(&dir) {
                    assert_ne!(attempt.file.path, later);
                    assert_eq!(
                        lock_is_held(&dir, attempt.id),
                        attempt.file.path == alone,
                        "{:?}",
                        attempt.file.path
                    );
                }
                fs::write(&alone_gate, b"").unwrap();
            }
        });
        let order: Vec<_> = fx
            .prober
            .probe_all(vec![first.item(), alone.item_in(true), later.item()])
            .map(|output| {
                let path = output.pending.outcome().path.clone();
                output.pending.commit().unwrap();
                path
            })
            .collect();
        observer.join().unwrap();
        assert_eq!(order, [first.file.path, alone.file.path, later.file.path]);
    }
}
