//! What the child's own failures are: the probe's, never the plugin's.

use std::fs;

use crate::{Exit, NotRecorded};

use crate::probes::tests::support::{fake_item, fixture, probe_one};

#[test]
fn a_child_that_cannot_use_the_sentinel_directory_is_never_started_and_blames_nobody() {
    let fx = fixture();
    // The child makes its locks in `tmp`: make that unusable for it and for nobody else.
    let tmp = fx.dir.path().join("tmp");
    fs::remove_dir(&tmp).unwrap();
    fs::write(&tmp, b"not a folder").unwrap();
    for name in ["a", "b"] {
        let output = probe_one(&fx.prober, fake_item(name));
        assert!(
            matches!(
                output.pending.outcome().result,
                Err(NotRecorded::NeverStarted(Exit::Exited(_)))
            ),
            "{:?}",
            output.pending.outcome().result
        );
        output.pending.commit().unwrap();
    }
}
