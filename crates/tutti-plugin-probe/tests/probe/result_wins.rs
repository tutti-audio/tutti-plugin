//! A plugin that delivered its listing and then failed to unload keeps the listing.

use std::time::Duration;

use tutti_plugin_db::{Note, Status};
use tutti_plugin_scan::Ended;

use crate::support::{Tree, fixture, formats, recorded};

fn probe(mode: &str) -> Vec<(tutti_plugin_db::FileRecord, Ended)> {
    let mut fx = fixture();
    fx.limited(Duration::from_secs(2), 1);
    let tree = Tree::new(fx.folder.path());
    formats()
        .into_iter()
        .map(|format| {
            let plugin = tree.fault(format, "fault", mode);
            let probed = fx.prober.probe(plugin.item());
            let seen = (recorded(&probed.pending).0.clone(), probed.ended);
            probed.pending.commit(|_| Ok::<(), ()>(())).unwrap();
            // The child is gone and its lock is free: nothing of the attempt is left running.
            assert!(fx.attempts_with("lock").is_empty());
            seen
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
    for (row, ended) in probe("hang-in-deinit") {
        assert!(
            matches!(notes(&row), [Note::UnloadHung { .. }]),
            "{:?}",
            notes(&row)
        );
        assert_eq!(ended, Ended::KilledAtLimit);
    }
}

#[test]
fn a_module_that_crashes_unloading_is_listed_with_a_note() {
    for (row, ended) in probe("crash-in-deinit") {
        assert!(
            matches!(notes(&row), [Note::UnloadCrashed { .. }]),
            "{:?}",
            notes(&row)
        );
        assert!(matches!(ended, Ended::Exited(_)), "{ended:?}");
    }
}
