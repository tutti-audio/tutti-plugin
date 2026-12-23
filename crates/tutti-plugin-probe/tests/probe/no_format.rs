//! A probe built with no format's binding opens nothing.

#![cfg(not(any(feature = "clap", feature = "vst3")))]

use tutti_plugin_db::{FailureKind, Status};

use crate::support::{fake_item, fixture, recorded};

#[test]
fn every_file_is_incompatible_to_a_probe_with_no_format() {
    let fx = fixture();
    let output = fx.prober.probe(fake_item("anything"));
    let (record, retry_alone) = recorded(output.pending.outcome());
    assert!(
        matches!(&record.status, Status::Failed(failure) if failure.kind == FailureKind::Incompatible)
    );
    assert!(!retry_alone);
}
