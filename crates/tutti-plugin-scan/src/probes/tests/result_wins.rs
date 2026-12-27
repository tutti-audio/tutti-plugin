//! A plugin that delivered its listing and then failed to unload keeps the listing.

use std::thread;

use crate::Exit;
use tutti_plugin_db::{Note, Status};

use crate::probes::tests::support::{Tree, fixture, formats, limit_for, probe_one, recorded};

fn probe(mode: &str) -> Vec<(tutti_plugin_db::FileRecord, Exit)> {
    // The formats side by side: one that hangs takes its whole limit.
    let probe_format = move |format| {
        let mut fx = fixture();
        fx.limited(limit_for(mode), 1);
        let plugin = Tree::new(fx.folder.path()).fault(format, "fault", mode);
        let output = probe_one(&fx.prober, plugin.item());
        let observations = (recorded(output.pending.outcome()).0.clone(), output.exit);
        output.pending.commit().unwrap();
        // The child is gone and its lock is free: nothing of the attempt is left running.
        assert!(fx.attempts_with("lock").is_empty());
        observations
    };
    thread::scope(|scope| {
        let probing: Vec<_> = formats()
            .into_iter()
            .map(|format| scope.spawn(move || probe_format(format)))
            .collect();
        probing
            .into_iter()
            .map(|each| each.join().unwrap())
            .collect()
    })
}

fn notes(record: &tutti_plugin_db::FileRecord) -> &[Note] {
    match &record.status {
        Status::Listed(contents) => &contents.notes,
        other => panic!("not a listing: {other:?}"),
    }
}

#[test]
fn a_module_that_hangs_unloading_is_killed_and_listed_with_a_note() {
    for (record, exit) in probe("hang-in-deinit") {
        assert!(
            matches!(notes(&record), [Note::UnloadHung { .. }]),
            "{:?}",
            notes(&record)
        );
        assert_eq!(exit, Exit::KilledAtLimit);
    }
}

#[test]
fn a_module_that_crashes_unloading_is_listed_with_a_note() {
    for (record, exit) in probe("crash-in-deinit") {
        assert!(
            matches!(notes(&record), [Note::UnloadCrashed { .. }]),
            "{:?}",
            notes(&record)
        );
        assert!(matches!(exit, Exit::Exited(_)), "{exit:?}");
    }
}

/// The plugins are written before the plugin is asked which others they replace.
#[cfg(feature = "vst3")]
#[test]
fn a_plugin_that_fails_to_say_what_it_replaces_is_listed_with_a_note() {
    use tutti_plugin_db::FailureKind;

    let unread = |mode| {
        let (record, _) = probe(mode).pop().unwrap();
        assert_eq!(record.file.format, tutti_plugin_db::Format::Vst3);
        match notes(&record) {
            [Note::ReplacesUnread { kind, .. }] => kind.clone(),
            other => panic!("{mode}: {other:?}"),
        }
    };
    assert!(matches!(unread("crash-in-compat"), FailureKind::Crashed(_)));
    assert!(matches!(
        unread("hang-in-compat"),
        FailureKind::TimedOut { .. }
    ));
}
