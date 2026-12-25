//! A suspect is probed again alone until it is confirmed or it clears.

use crate::test_support::file_of;
use std::fs;

use tutti_plugin_db::{Crash, FailureKind, Status};

use crate::probes::tests::support::{
    Tree, attempts, commit, fixture, formats, is_locked, limit_for, recorded, until,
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
        // The limit among others is under the plugin's sleep and leaves the child time to start; the limit
        // alone has a great deal more.
        let limit = limit_for("hang");
        fx.limited(limit, 60);
        let tree = Tree::new(fx.folder.path());
        let plugin = tree.fault(format, "slow", "slow(6000)");

        let mut database = tutti_plugin_db::Database::new();
        let mut probes = fx.prober.probe_all(vec![plugin.item()]);
        let first = probes.next().unwrap();
        let (record, retry_alone) = recorded(first.pending.outcome());
        assert!(retry_alone);
        assert!(matches!(
            &record.status,
            Status::Suspected(failure)
                if failure.kind == FailureKind::TimedOut { limit }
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
fn a_file_alone_starts_after_every_other_file_and_by_itself() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(4);
        let tree = Tree::new(fx.folder.path());
        let (gate, alone_gate) = (fx.path("others.go"), fx.path("alone.go"));
        let wait = |gate: &std::path::Path| format!("wait-for-file({})", gate.display());
        let alone = tree.fault(format, "alone", &wait(&alone_gate));
        let first = tree.fault(format, "first", &wait(&gate));
        let later = tree.fault(format, "later", &wait(&gate));

        let observer = std::thread::spawn({
            let dir = fx.dir.clone();
            let alone = alone.file.path.clone();
            move || {
                // Both files behind the one alone in the list run, and it has not been made an attempt.
                until("two children", || {
                    attempts(&dir)
                        .iter()
                        .filter(|a| is_locked(&dir, a.id))
                        .count()
                        == 2
                });
                assert!(attempts(&dir).iter().all(|a| file_of(a).path != alone));
                fs::write(&gate, b"").unwrap();
                // The file alone runs, and nothing else does: every other attempt's lock is free.
                until("the child of the file alone", || {
                    attempts(&dir)
                        .iter()
                        .any(|a| file_of(a).path == alone && is_locked(&dir, a.id))
                });
                for attempt in attempts(&dir) {
                    assert_eq!(
                        is_locked(&dir, attempt.id),
                        file_of(&attempt).path == alone,
                        "{:?}",
                        file_of(&attempt).path
                    );
                }
                fs::write(&alone_gate, b"").unwrap();
            }
        });
        let order: Vec<_> = fx
            .prober
            .probe_all(vec![alone.item_in(true), first.item(), later.item()])
            .map(|output| {
                let path = output.pending.outcome().path.clone();
                output.pending.commit().unwrap();
                path
            })
            .collect();
        observer.join().unwrap();
        assert_eq!(order.len(), 3);
        assert_eq!(order[2], alone.file.path);
    }
}

#[test]
fn the_files_that_run_together_end_before_a_suspect_is_opened_again() {
    for format in formats() {
        let mut fx = fixture();
        // One child at a time, so the results come in the order the children started.
        fx.parallel(1);
        let tree = Tree::new(fx.folder.path());
        let crasher = tree.fault(format, "crasher", "segfault");
        let first = tree.fault(format, "first", "ok");
        let second = tree.fault(format, "second", "ok");

        let order: Vec<_> = fx
            .prober
            .probe_all([&crasher, &first, &second].map(|plugin| plugin.item()))
            .map(|output| {
                let path = output.pending.outcome().path.clone();
                output.pending.commit().unwrap();
                path
            })
            .collect();
        let [crasher, first, second] = [crasher, first, second].map(|plugin| plugin.file.path);
        assert_eq!(
            order,
            [crasher.clone(), first, second, crasher.clone(), crasher]
        );
    }
}
