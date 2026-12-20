//! The `Probes` as an iterator.

use tutti_plugin_scan::{Exit, NotRecorded};

use crate::support::{fake_item, fixture};

#[test]
fn the_iterator_starts_nothing_until_it_is_asked_for_a_result() {
    let fx = fixture();
    let mut probes = fx.prober.probe_all(vec![fake_item("a")]);
    assert!(fx.extensions().is_empty());
    assert!(probes.next().is_some());
}

#[test]
fn an_empty_list_ends_at_once_and_stays_ended() {
    let fx = fixture();
    let mut probes = fx.prober.probe_all(Vec::new());
    for _ in 0..3 {
        assert!(probes.next().is_none());
    }
}

#[test]
fn a_probe_that_cannot_start_is_a_result_and_the_rest_of_the_list_goes_on() {
    let mut fx = fixture();
    fx.prober.command = fx.path("no such probe");
    let probes: Vec<_> = fx
        .prober
        .probe_all(vec![fake_item("a"), fake_item("b"), fake_item("c")])
        .collect();
    assert_eq!(probes.len(), 3);
    for output in &probes {
        assert!(matches!(
            output.pending.outcome().result,
            Err(NotRecorded::NotSpawned(_))
        ));
        assert_eq!(output.exit, Exit::Unknown);
        assert!(output.child_handle.is_none());
    }
    let mut paths: Vec<_> = probes
        .iter()
        .map(|p| p.pending.outcome().path.clone())
        .collect();
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 3);
    // No process had an attempt, so none is left on disk.
    assert!(fx.extensions().is_empty(), "{:?}", fx.extensions());
}

#[cfg(any(feature = "clap", feature = "vst3"))]
mod real {
    use tutti_plugin_db::Status;
    use tutti_plugin_scan::ExitStatus;

    use crate::support::{Tree, commit, fixture, formats, recorded, run_all};

    #[test]
    fn one_file_that_behaves_is_described_and_its_process_exited_cleanly() {
        for format in formats() {
            let fx = fixture();
            let plugin = Tree::new(fx.folder.path()).test_plugin(format, "own");
            let output = fx.prober.probe(plugin.item());
            assert!(matches!(
                recorded(output.pending.outcome()).0.status,
                Status::Listed(_)
            ));
            assert_eq!(
                output.exit,
                tutti_plugin_scan::Exit::Exited(ExitStatus::Code(0))
            );
            let mut database = tutti_plugin_db::Database::new();
            commit(&mut database, output);
            assert!(fx.extensions().is_empty());
        }
    }

    #[test]
    fn every_child_is_gone_and_every_lock_free_when_the_iterator_ends() {
        for format in formats() {
            let mut fx = fixture();
            fx.parallel(3);
            let tree = Tree::new(fx.folder.path());
            let items = (0..6)
                .map(|n| {
                    tree.fault(
                        format,
                        &format!("p{n}"),
                        if n % 2 == 0 { "ok" } else { "refuse" },
                    )
                    .item()
                })
                .collect();
            let (database, observations) = run_all(&fx.prober, items);
            assert_eq!(observations.len(), 6);
            assert_eq!(database.len(), 6);
            assert!(fx.extensions().is_empty());
        }
    }
}
