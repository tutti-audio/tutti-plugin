//! Every way a plugin can fail ends in the outcome its fault is, whichever format it is in.

use std::time::Duration;

use tutti_plugin_db::{Crash, FailureKind, MalformedKind, Status};
use tutti_plugin_scan::{Ended, ExitStatus};

use crate::support::{Tree, fixture, formats, recorded};

/// The status a segmentation fault ends a process with on this OS: the signal, or the access violation.
const SEGFAULT: Crash = if cfg!(windows) {
    Crash::Exit(0xC000_0005_u32 as i32)
} else {
    Crash::Signal(11)
};

fn kind_of(status: &Status) -> &FailureKind {
    match status {
        Status::Failed(failure) | Status::Suspected(failure) => &failure.kind,
        other => panic!("not a failure: {other:?}"),
    }
}

/// The row a fault plugin in `mode` is probed to, and how the process ended.
fn probe(mode: &str) -> Vec<(tutti_plugin_db::FileRecord, bool, Ended)> {
    let mut fx = fixture();
    // A plugin that hangs meets this limit; the others are done long before it.
    fx.limited(Duration::from_secs(2), 1);
    let tree = Tree::new(fx.folder.path());
    formats()
        .into_iter()
        .map(|format| {
            let plugin = tree.fault(format, "fault", mode);
            let probed = fx.prober.probe(plugin.item());
            let (row, retry) = recorded(&probed.pending);
            let seen = (row.clone(), retry, probed.ended);
            probed.pending.commit(|_| Ok::<(), ()>(())).unwrap();
            seen
        })
        .collect()
}

#[test]
fn a_crash_is_a_suspect_to_be_probed_again_alone() {
    for (row, retry_alone, ended) in probe("segfault") {
        assert_eq!(
            kind_of(&row.status),
            &FailureKind::Crashed(SEGFAULT),
            "{row:?}"
        );
        assert!(matches!(row.status, Status::Suspected(_)));
        assert!(retry_alone);
        let Ended::Exited(status) = ended else {
            panic!("{ended:?}")
        };
        assert_eq!(
            status,
            if cfg!(windows) {
                ExitStatus::Code(0xC000_0005_u32 as i32)
            } else {
                ExitStatus::Signal(11)
            }
        );
    }
}

#[cfg(unix)]
#[test]
fn an_abort_is_a_crash_by_the_signal_that_ends_it() {
    for (row, ..) in probe("abort") {
        assert_eq!(
            kind_of(&row.status),
            &FailureKind::Crashed(Crash::Signal(6))
        );
    }
}

#[cfg(windows)]
#[test]
fn an_abort_is_a_crash() {
    for (row, ..) in probe("abort") {
        assert!(matches!(
            kind_of(&row.status),
            FailureKind::Crashed(Crash::Exit(_))
        ));
    }
}

#[test]
fn an_exit_status_is_a_crash_even_when_it_is_zero() {
    for code in [7, 0] {
        for (row, retry_alone, _) in probe(&format!("exit({code})")) {
            assert_eq!(
                kind_of(&row.status),
                &FailureKind::Crashed(Crash::Exit(code))
            );
            assert!(retry_alone);
        }
    }
}

#[cfg(unix)]
#[test]
fn a_kill_from_outside_is_an_interruption_and_never_a_crash() {
    use tutti_plugin_db::Interruption;

    for (row, retry_alone, _) in probe("sigkill-self") {
        assert_eq!(
            kind_of(&row.status),
            &FailureKind::Interrupted(Interruption::Signal(9))
        );
        assert!(retry_alone);
    }
}

#[test]
fn a_hang_is_killed_at_the_limit_and_is_a_timeout() {
    for (row, retry_alone, ended) in probe("hang") {
        assert_eq!(
            kind_of(&row.status),
            &FailureKind::TimedOut {
                limit: Duration::from_secs(2)
            }
        );
        assert!(retry_alone);
        assert_eq!(ended, Ended::KilledAtLimit);
    }
}

#[test]
fn a_refusal_is_a_failure_that_is_not_confirmed_alone() {
    for (row, retry_alone, _) in probe("refuse") {
        assert_eq!(kind_of(&row.status), &FailureKind::Refused);
        assert!(matches!(row.status, Status::Failed(_)));
        assert!(!retry_alone);
    }
}

#[test]
fn a_plugin_listed_twice_and_one_listed_never_are_malformed() {
    for (row, ..) in probe("duplicate-id") {
        assert_eq!(
            kind_of(&row.status),
            &FailureKind::Malformed(MalformedKind::DuplicateId)
        );
    }
    for (row, ..) in probe("empty") {
        assert_eq!(
            kind_of(&row.status),
            &FailureKind::Malformed(MalformedKind::Empty)
        );
    }
}

#[test]
fn a_plugin_that_behaves_is_listed() {
    for (row, retry_alone, ended) in probe("ok") {
        let Status::Listed(contents) = &row.status else {
            panic!("{row:?}")
        };
        assert_eq!(contents.plugins.len(), 1);
        assert!(!retry_alone);
        assert_eq!(ended, Ended::Exited(ExitStatus::Code(0)));
    }
}

#[cfg(unix)]
#[test]
fn a_plugin_that_closes_descriptor_zero_does_not_end_its_probe() {
    for (row, ..) in probe("close-fd-0") {
        assert!(matches!(row.status, Status::Listed(_)), "{row:?}");
    }
}

#[test]
fn a_sidecar_that_names_no_mode_makes_the_module_refuse() {
    for (row, ..) in probe("not a mode") {
        assert_eq!(kind_of(&row.status), &FailureKind::Refused);
    }
}
