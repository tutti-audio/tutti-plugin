use tutti_plugin_db::{Crash, FailureKind, Format, MalformedKind, Note, Status};

use crate::support::{attempt, failure, file, listed, observation, record, vst3_id};

fn base() -> tutti_plugin_db::FileRecord {
    listed(file("plugins/a.vst3", Format::Vst3, 1, 1), &[vst3_id(1)])
}

#[test]
fn a_record_contains_the_attempt_that_wrote_it() {
    let record = base();
    assert!(record.contains_attempt(record.attempt));
    assert!(!record.contains_attempt(attempt(200)));
}

#[test]
fn a_failed_or_suspected_record_contains_each_observation_s_attempt() {
    let observations = vec![
        observation(5, FailureKind::Crashed(Crash::Signal(11))),
        observation(6, FailureKind::Crashed(Crash::Signal(11))),
    ];
    for status in [
        Status::Failed(failure(
            FailureKind::Crashed(Crash::Signal(11)),
            observations.clone(),
        )),
        Status::Suspected(failure(
            FailureKind::Crashed(Crash::Signal(11)),
            observations.clone(),
        )),
    ] {
        let record = record(file("plugins/b.vst3", Format::Vst3, 1, 1), status);
        assert!(record.contains_attempt(attempt(5)));
        assert!(record.contains_attempt(attempt(6)));
        assert!(!record.contains_attempt(attempt(7)));
    }
}

#[test]
fn a_listed_record_contains_the_attempts_of_its_notes() {
    let mut listed = base();
    let Status::Listed(contents) = &mut listed.status else {
        unreachable!()
    };
    contents.notes = vec![
        Note::Suspect(vec![observation(3, FailureKind::Crashed(Crash::Exit(1)))]),
        Note::UnloadHung {
            attempt: attempt(4),
        },
        Note::UnloadCrashed {
            attempt: attempt(8),
        },
        Note::Skipped {
            index: 9,
            kind: FailureKind::Malformed(MalformedKind::Descriptor),
            message: "a name that is not text".to_owned(),
        },
    ];
    for n in [3, 4, 8] {
        assert!(listed.contains_attempt(attempt(n)), "attempt {n}");
    }
    assert!(!listed.contains_attempt(attempt(9)));
}
