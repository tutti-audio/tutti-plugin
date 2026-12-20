//! A plugin that delivered its listing and then failed to unload keeps the listing.

use tutti_plugin_db::{Note, Status};
use tutti_plugin_scan::Exit;

use crate::support::{Tree, fixture, formats, limit_for, recorded};

fn probe(mode: &str) -> Vec<(tutti_plugin_db::FileRecord, Exit)> {
    let mut fx = fixture();
    fx.limited(limit_for(mode), 1);
    let tree = Tree::new(fx.folder.path());
    formats()
        .into_iter()
        .map(|format| {
            let plugin = tree.fault(format, "fault", mode);
            let output = fx.prober.probe(plugin.item());
            let observations = (recorded(&output.pending).0.clone(), output.exit);
            output.pending.commit(|_| Ok::<(), ()>(())).unwrap();
            // The child is gone and its lock is free: nothing of the attempt is left running.
            assert!(fx.attempts_with("lock").is_empty());
            observations
        })
        .collect()
}

fn notes(row: &tutti_plugin_db::FileRecord) -> &[Note] {
    match &row.status {
        Status::Listed(contents) => &contents.notes,
        other => panic!("not a listing: {other:?}"),
    }
}

#[test]
fn a_module_that_hangs_unloading_is_killed_and_listed_with_a_note() {
    for (row, exit) in probe("hang-in-deinit") {
        assert!(
            matches!(notes(&row), [Note::UnloadHung { .. }]),
            "{:?}",
            notes(&row)
        );
        assert_eq!(exit, Exit::KilledAtLimit);
    }
}

#[test]
fn a_module_that_crashes_unloading_is_listed_with_a_note() {
    for (row, exit) in probe("crash-in-deinit") {
        assert!(
            matches!(notes(&row), [Note::UnloadCrashed { .. }]),
            "{:?}",
            notes(&row)
        );
        assert!(matches!(exit, Exit::Exited(_)), "{exit:?}");
    }
}
