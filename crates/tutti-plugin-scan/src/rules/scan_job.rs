use tutti_plugin_db::{DiffEntry, FailureKind, FileRecord, Note, PluginFile, Status};

use crate::{Policy, Retries, SCANNER_VERSION};

/// `kClassesDiscardable` of VST3's `PFactoryInfo::FactoryFlags`: the host does not cache the class information.
const CLASSES_DISCARDABLE: u32 = 1 << 0;

/// One file to probe, with what the accounting needs of it, by value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScanJob {
    /// The file as the search found it.
    pub(crate) file: PluginFile,
    /// Why it is probed.
    pub(crate) reason: Reason,
    /// The record the file had, when it had one.
    pub(crate) previous: Option<FileRecord>,
    /// Whether to probe it with no other probe running.
    pub(crate) alone: bool,
}

/// Why a file is probed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum Reason {
    /// No record had its path.
    New,
    /// The file changed since its record was written.
    Changed,
    /// Its listing may not be cached: it is probed on every scan.
    Uncacheable,
    /// Listed, but the scan ended before the file's plugins said which others they replace.
    Unfinished,
    /// Suspected of crashing or hanging: probed alone.
    Suspect,
    /// A failure that may be mended: the attempts so far.
    Retry {
        /// The attempts the record records.
        attempts: u32,
    },
    /// Its record was written by another scanner revision.
    NewScanner,
}

impl ScanJob {
    /// The same file again, alone, against the record its first sighting made: the confirming re-probe.
    pub(crate) fn retry_alone(self, record: FileRecord) -> ScanJob {
        ScanJob {
            alone: true,
            previous: Some(record),
            ..self
        }
    }
}

/// What to probe: the policy's reading of what [`SearchResult::diff`](tutti_plugin_db::SearchResult::diff) found.
///
/// A pure function of the entries and the policy; it reads no file. It picks, in entry order:
///
/// | DiffEntry | Record | Picked as |
/// |---|---|---|
/// | `New` | | [`Reason::New`] |
/// | `Changed` | listed and [cacheable], or failed or suspected | [`Reason::Changed`] |
/// | `Changed`, `Unchanged`, `Moved` | listed, not cacheable | [`Reason::Uncacheable`] |
/// | `Unchanged`, `Moved` | listed with a suspect note, fewer than [`Policy::max_suspect_attempts`] observations | [`Reason::Suspect`], alone |
/// | `Unchanged`, `Moved` | listed, interrupted while it said what it replaces | [`Reason::Unfinished`] |
/// | `Unchanged`, `Moved` | failed or suspected by another [`SCANNER_VERSION`] revision | [`Reason::NewScanner`] |
/// | `Unchanged`, `Moved` | failed, fewer attempts than its kind's [`Retries`] | [`Reason::Retry`] |
/// | `Unchanged`, `Moved` | suspected, fewer than [`Policy::max_suspect_attempts`] | [`Reason::Suspect`], alone |
///
/// Any other entry is not picked, which includes the files whose attempts ran out. Nothing here applies
/// anything: the app applies the [`Moved`](tutti_plugin_db::DiffEntry::Moved) and [`Removed`](tutti_plugin_db::DiffEntry::Removed) entries and each recorded outcome.
pub(crate) fn scan_jobs<'a>(
    entries: &'a [DiffEntry],
    policy: &'a Policy,
) -> impl Iterator<Item = ScanJob> + 'a {
    entries
        .iter()
        .filter_map(|entry| decide(entry, policy).map(Pick::into_job))
}

/// Whether a record's listing may be kept between scans: a listed record whose factory does not say its classes are
/// discardable (VST3's `kClassesDiscardable`, "the host does not cache class information").
pub(crate) fn cacheable(record: &FileRecord) -> bool {
    match &record.status {
        Status::Listed(contents) => contents.factory_flags & CLASSES_DISCARDABLE == 0,
        _ => true,
    }
}

/// What `decide` picked of an entry, by reference.
struct Pick<'a> {
    file: &'a PluginFile,
    previous: Option<&'a FileRecord>,
    reason: Reason,
    alone: bool,
}

impl Pick<'_> {
    fn into_job(self) -> ScanJob {
        ScanJob {
            file: self.file.clone(),
            reason: self.reason,
            previous: self.previous.cloned(),
            alone: self.alone,
        }
    }
}

fn decide<'a>(entry: &'a DiffEntry, policy: &Policy) -> Option<Pick<'a>> {
    match entry {
        DiffEntry::New(file) => Some(Pick {
            file,
            previous: None,
            reason: Reason::New,
            alone: false,
        }),
        DiffEntry::Changed { file, record } => {
            let reason = if is_listed(record) && !cacheable(record) {
                Reason::Uncacheable
            } else {
                Reason::Changed
            };
            Some(scan(file, record, reason, false))
        }
        DiffEntry::Unchanged { file, record } | DiffEntry::Moved { file, record } => {
            unchanged_record(file, record, policy)
        }
        _ => None,
    }
}

fn is_listed(record: &FileRecord) -> bool {
    matches!(record.status, Status::Listed(_))
}

fn scan<'a>(file: &'a PluginFile, record: &'a FileRecord, reason: Reason, alone: bool) -> Pick<'a> {
    Pick {
        file,
        previous: Some(record),
        reason,
        alone,
    }
}

/// A file the search found as its record has it.
fn unchanged_record<'a>(
    file: &'a PluginFile,
    record: &'a FileRecord,
    policy: &Policy,
) -> Option<Pick<'a>> {
    match &record.status {
        Status::Listed(_) if !cacheable(record) => {
            Some(scan(file, record, Reason::Uncacheable, false))
        }
        Status::Listed(contents) => {
            let suspects = contents.notes.iter().find_map(|note| match note {
                Note::Suspect(observations) => Some(observations.len()),
                _ => None,
            });
            let unfinished = contents.notes.iter().any(|note| {
                matches!(
                    note,
                    Note::ReplacesUnread {
                        kind: FailureKind::Interrupted(_),
                        ..
                    }
                )
            });
            match suspects {
                None => unfinished.then(|| scan(file, record, Reason::Unfinished, false)),
                Some(observations) => {
                    let attempts = u32::try_from(observations).unwrap_or(u32::MAX);
                    (attempts < policy.max_suspect_attempts)
                        .then(|| scan(file, record, Reason::Suspect, true))
                }
            }
        }
        Status::Failed(_) | Status::Suspected(_) if record.scanner_version != SCANNER_VERSION => {
            Some(scan(file, record, Reason::NewScanner, false))
        }
        Status::Failed(failure) => {
            let reason = Reason::Retry {
                attempts: failure.attempts,
            };
            (failure.attempts < retries(&failure.kind, &policy.retries))
                .then(|| scan(file, record, reason, false))
        }
        Status::Suspected(failure) => (failure.attempts < policy.max_suspect_attempts)
            .then(|| scan(file, record, Reason::Suspect, true)),
        _ => None,
    }
}

/// How many attempts a failed kind gets in all. A crash or a timeout is confirmed already, and a refusal by the
/// system is mended only by a changed file: none.
fn retries(kind: &FailureKind, retries: &Retries) -> u32 {
    match kind {
        FailureKind::Refused => retries.refused,
        FailureKind::Malformed(_) => retries.malformed,
        FailureKind::Incompatible => retries.incompatible,
        FailureKind::Io(_) => retries.io,
        _ => 0,
    }
}

#[cfg(test)]
mod tests;
