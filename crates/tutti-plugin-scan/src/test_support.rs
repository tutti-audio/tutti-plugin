//! Builders the unit tests share: values, never processes.

use crate::Task;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::plugin_files::{PluginFileError, read_plugin_file};
use std::time::Duration;

use crate::{
    Attempt, ChildResult, DescribeError, Evidence, Exit, ExitStatus, NotRecorded, Outcome, Phase,
    Policy, Verdict,
};
use tutti_plugin_db::{
    AttemptId, ClapId, Contents, FailureKind, FileRecord, FileStamp, Fingerprint, Format, Note,
    PluginFile, PluginId, PluginRecord, SearchFolder, Status, Timestamp,
};

/// An absolute path on the OS the test runs on.
pub(crate) fn abs(rest: &str) -> PathBuf {
    let folder = if cfg!(windows) { "C:\\" } else { "/" };
    PathBuf::from(folder).join(rest)
}

pub(crate) fn ts(secs: i64) -> Timestamp {
    Timestamp { secs, nanos: 0 }
}

/// A fingerprint that differs by `size` alone.
pub(crate) fn fingerprint(size: u64) -> Fingerprint {
    Fingerprint {
        scheme: 1,
        module: FileStamp {
            size,
            modified: Some(ts(1_000)),
            changed: Some(ts(2_000)),
            identity: Some(77),
        },
        companions: BTreeMap::new(),
    }
}

pub(crate) fn file_sized(path: &str, format: Format, size: u64) -> PluginFile {
    let path = abs(path);
    PluginFile {
        load_path: path.clone(),
        format,
        folder: SearchFolder {
            path: path.parent().unwrap().to_owned(),
            group: 1,
            index: 1,
        },
        fingerprint: fingerprint(size),
        path,
    }
}

pub(crate) fn file(path: &str) -> PluginFile {
    file_sized(path, Format::Clap, 4096)
}

pub(crate) fn id(n: u8) -> AttemptId {
    AttemptId::from([n; 16])
}

pub(crate) fn clap_id(text: &str) -> PluginId {
    PluginId::Clap(ClapId::new(text.to_owned()).unwrap())
}

pub(crate) fn plugin(id: PluginId, tags: &[&str]) -> PluginRecord {
    PluginRecord {
        name: format!("plugin {id}"),
        id,
        vendor: None,
        version: None,
        url: None,
        description: None,
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        replaces: Vec::new(),
    }
}

pub(crate) fn contents() -> Contents {
    Contents {
        plugins: vec![plugin(clap_id("com.example.a"), &["instrument"])],
        factory_flags: 0,
        notes: Vec::new(),
    }
}

pub(crate) const LIMIT: Duration = Duration::from_secs(15);

/// Attempt `n` at `file`: it started at second `n`, `alone` or not.
pub(crate) fn attempt(n: u8, file: &PluginFile, alone: bool) -> Attempt {
    Attempt {
        id: id(n),
        task: Task::Describe(file.clone()),
        started: ts(i64::from(n)),
        alone,
        limit: LIMIT,
    }
}

/// What a probe that was watched to its end saw, with plugin code running.
pub(crate) fn without_result(attempt: Attempt, phase: Option<Phase>, exit: Exit) -> Evidence {
    Evidence {
        attempt,
        child_result: ChildResult::Missing,
        phase,
        exit,
    }
}

pub(crate) fn crash(attempt: Attempt) -> Evidence {
    without_result(
        attempt,
        Some(Phase::Loading),
        Exit::Exited(ExitStatus::Signal(11)),
    )
}

pub(crate) fn timeout(attempt: Attempt) -> Evidence {
    without_result(attempt, Some(Phase::Loading), Exit::KilledAtLimit)
}

pub(crate) fn interrupted(attempt: Attempt) -> Evidence {
    without_result(attempt, Some(Phase::Loading), Exit::Unknown)
}

pub(crate) fn with_result(attempt: Attempt, result: Result<Contents, DescribeError>) -> Evidence {
    Evidence {
        attempt,
        child_result: match result {
            Ok(contents) => ChildResult::Described(contents),
            Err(failure) => ChildResult::Failed(failure),
        },
        phase: Some(Phase::Unloading),
        exit: Exit::Exited(ExitStatus::Code(0)),
    }
}

pub(crate) fn described(attempt: Attempt) -> Evidence {
    with_result(attempt, Ok(contents()))
}

pub(crate) fn failed(attempt: Attempt, kind: FailureKind) -> Evidence {
    with_result(
        attempt,
        Err(DescribeError {
            kind,
            message: Some("why".to_owned()),
        }),
    )
}

/// The record an outcome made; the outcome is expected to have one.
pub(crate) fn recorded(outcome: Outcome) -> (FileRecord, bool) {
    match outcome.result {
        Ok(Verdict {
            record,
            retry_alone,
        }) => (record, retry_alone),
        other => panic!("expected a recorded record, got {other:?}"),
    }
}

pub(crate) fn not_recorded(outcome: Outcome) -> NotRecorded {
    match outcome.result {
        Err(why) => why,
        Ok(record) => panic!("expected nothing recorded, got {record:?}"),
    }
}

/// Folds each result in turn against the record the one before made, as an app applying them in order does, and
/// returns every record with its `retry_alone`.
pub(crate) fn fold(results: &[Evidence], policy: &Policy) -> Vec<(FileRecord, bool)> {
    let mut records: Vec<(FileRecord, bool)> = Vec::new();
    for result in results {
        let previous = records.last().map(|(record, _)| record);
        records.push(recorded(result.outcome(
            file_of(&result.attempt),
            previous,
            policy,
        )));
    }
    records
}

/// The file an attempt describes.
pub(crate) fn file_of(attempt: &Attempt) -> &PluginFile {
    match &attempt.task {
        Task::Describe(file) => file,
        other => panic!("not a file: {other:?}"),
    }
}

/// The failure of a failed or suspected record.
pub(crate) fn failure(record: &FileRecord) -> &tutti_plugin_db::Failure {
    match &record.status {
        Status::Failed(failure) | Status::Suspected(failure) => failure,
        other => panic!("expected a failed or suspected record, got {other:?}"),
    }
}

/// The notes of a listed record.
pub(crate) fn notes(record: &FileRecord) -> &[Note] {
    match &record.status {
        Status::Listed(contents) => &contents.notes,
        other => panic!("expected a listed record, got {other:?}"),
    }
}

pub(crate) fn is_failed(record: &FileRecord) -> bool {
    matches!(record.status, Status::Failed(_))
}

pub(crate) fn is_suspected(record: &FileRecord) -> bool {
    matches!(record.status, Status::Suspected(_))
}

/// The plugin file at `path`, read as a search reads one, ranked first under its own folder.
pub(crate) fn read_at(path: &Path, format: Format) -> Result<PluginFile, PluginFileError> {
    let path = std::path::absolute(path)?;
    let folder = SearchFolder {
        path: path.parent().unwrap().to_owned(),
        group: 0,
        index: 0,
    };
    read_plugin_file(&path, format, folder)
}
