//! A `Probes` runs as many probes at once as it is told to, and settles every file.

use std::fs;

use tutti_plugin_db::{FailureKind, Status};

use crate::probes::tests::support::{Tree, fixture, formats, run_all, until};

#[test]
fn eight_mixed_files_settle_with_four_children_alive_at_once() {
    for format in formats() {
        let mut fx = fixture();
        fx.parallel(4);
        let tree = Tree::new(fx.folder.path());
        let gate = fx.path("gate");
        let waiting: Vec<_> = (0..4)
            .map(|n| {
                tree.fault(
                    format,
                    &format!("waits{n}"),
                    &format!("wait-for-file({})", gate.display()),
                )
            })
            .collect();
        let own = tree.test_plugin(format, "own");
        let refuses = tree.fault(format, "refuses", "refuse");
        let exits = tree.fault(format, "exits", "exit(3)");
        let empty = tree.fault(format, "empty", "empty");
        let mut items: Vec<_> = waiting.iter().map(|plugin| plugin.item()).collect();
        items.extend([&own, &refuses, &exits, &empty].map(|plugin| plugin.item()));

        let dir = fx.dir.clone();
        let observer = std::thread::spawn({
            let gate = gate.clone();
            move || {
                let locks = || {
                    fs::read_dir(dir.path())
                        .unwrap()
                        .filter(|e| {
                            e.as_ref()
                                .unwrap()
                                .path()
                                .extension()
                                .is_some_and(|x| x == "lock")
                        })
                        .count()
                };
                // Four children hold four locks at the same moment, and a fifth is not started.
                until("four children at once", || locks() == 4);
                fs::write(&gate, b"").unwrap();
            }
        });
        let (database, observations) = run_all(&fx.prober, items);
        observer.join().unwrap();

        // Three launches for the one that exits (a shared, then two alone), one for each of the others.
        assert_eq!(observations.len(), 8 + 2);
        for plugin in &waiting {
            assert!(matches!(
                database.get(&plugin.file.path).unwrap().status,
                Status::Listed(_)
            ));
        }
        assert!(matches!(
            database.get(&own.file.path).unwrap().status,
            Status::Listed(_)
        ));
        let failed = |plugin: &crate::probes::tests::support::Plugin| match &database
            .get(&plugin.file.path)
            .unwrap()
            .status
        {
            Status::Failed(failure) => failure.kind.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(failed(&refuses), FailureKind::Refused);
        assert_eq!(
            failed(&exits),
            FailureKind::Crashed(tutti_plugin_db::Crash::Exit(3))
        );
        assert!(matches!(failed(&empty), FailureKind::Malformed(_)));
        assert!(fx.extensions().is_empty());
    }
}
