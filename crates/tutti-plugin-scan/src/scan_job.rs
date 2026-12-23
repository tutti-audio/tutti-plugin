use std::fmt;

use tutti_plugin_db::{DiffEntry, FailureKind, FileRecord, Note, PluginFile, Status};

use crate::{Policy, Retries, SCANNER_VERSION};

/// `kClassesDiscardable` of VST3's `PFactoryInfo::FactoryFlags`: the host does not cache the class information.
const CLASSES_DISCARDABLE: u32 = 1 << 0;
/// `kComponentNonDiscardable`: the module stays loaded while any of its components lives.
const COMPONENT_NON_DISCARDABLE: u32 = 1 << 3;

/// One file to probe, with what the accounting needs of it, by value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanJob {
    /// The file as the search found it.
    pub file: PluginFile,
    /// Why it is probed.
    pub reason: Reason,
    /// The record the file had, when it had one.
    pub previous: Option<FileRecord>,
    /// Whether to probe it with no other probe running.
    pub alone: bool,
}

/// Why a file is probed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    /// No record had its path.
    New,
    /// The file changed since its record was written.
    Changed,
    /// Its listing may not be cached: it is probed on every scan.
    Uncacheable,
    /// Suspected of crashing or hanging: probed alone.
    Suspect,
    /// A failure that may be mended: the attempts so far.
    Retry {
        /// The attempts the record records.
        attempts: u32,
    },
    /// Its record was written by another scanner revision.
    NewScanner,
    /// The app asked for it ([`ScanJob::rescan`]).
    Rescan,
}

impl ScanJob {
    /// The app's "rescan this plugin": the entry's file, probed whatever its record says.
    ///
    /// `None` for an entry with no file on disk: [`DiffEntry::Removed`], `NotSearched` and `InSkippedFolder`. This is also the
    /// way past a blind spot of the fingerprint, a same-size update that kept its times.
    pub fn rescan(entry: &DiffEntry) -> Option<ScanJob> {
        let (file, previous) = match entry {
            DiffEntry::New(file) => (file, None),
            DiffEntry::Changed { file, record }
            | DiffEntry::Unchanged { file, record }
            | DiffEntry::Moved { file, record } => (file, Some(record.clone())),
            _ => return None,
        };
        Some(ScanJob {
            file: file.clone(),
            reason: Reason::Rescan,
            previous,
            alone: false,
        })
    }

    /// The same file again, alone, against the record its first sighting made: the confirming re-probe.
    pub fn retry_alone(self, record: FileRecord) -> ScanJob {
        ScanJob {
            alone: true,
            previous: Some(record),
            ..self
        }
    }
}

/// Why a file is not probed again.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GivenUp {
    /// A deterministic failure that used up the attempts its kind gets.
    Failed {
        /// What it was.
        kind: FailureKind,
        /// The attempts it had.
        attempts: u32,
    },
    /// A suspect that used up [`Policy::max_suspect_attempts`].
    Suspected {
        /// The attempts it had.
        attempts: u32,
    },
}

impl fmt::Display for GivenUp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GivenUp::Failed { kind, attempts } => {
                write!(f, "{kind} ({attempts} attempts, not tried again)")
            }
            GivenUp::Suspected { attempts } => {
                write!(f, "suspected ({attempts} attempts, not tried again)")
            }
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
/// | `Changed` | listed and [cacheable](cacheable), or failed or suspected | [`Reason::Changed`] |
/// | `Changed`, `Unchanged`, `Moved` | listed, not cacheable | [`Reason::Uncacheable`] |
/// | `Unchanged`, `Moved` | listed with a suspect note, fewer than [`Policy::max_suspect_attempts`] observations | [`Reason::Suspect`], alone |
/// | `Unchanged`, `Moved` | failed or suspected by another [`SCANNER_VERSION`] revision | [`Reason::NewScanner`] |
/// | `Unchanged`, `Moved` | failed, fewer attempts than its kind's [`Retries`] | [`Reason::Retry`] |
/// | `Unchanged`, `Moved` | suspected, fewer than [`Policy::max_suspect_attempts`] | [`Reason::Suspect`], alone |
///
/// Any other entry is not picked; [`given_up`] lists the ones that a budget ran out for. Nothing here applies
/// anything: the app applies the [`Moved`](tutti_plugin_db::DiffEntry::Moved) and [`Removed`](tutti_plugin_db::DiffEntry::Removed) entries and each recorded outcome.
pub fn scan_jobs<'a>(
    entries: &'a [DiffEntry],
    policy: &'a Policy,
) -> impl Iterator<Item = ScanJob> + 'a {
    entries
        .iter()
        .filter_map(|entry| match decide(entry, policy) {
            Decision::Scan(pick) => Some(pick.into_job()),
            _ => None,
        })
}

/// The files [`scan_jobs`] does not pick because their attempts ran out, each with its [`GivenUp`] reason: the
/// budgets are the one part an app cannot recompute from the entries.
pub fn given_up<'a>(
    entries: &'a [DiffEntry],
    policy: &'a Policy,
) -> impl Iterator<Item = (&'a FileRecord, GivenUp)> + 'a {
    entries
        .iter()
        .filter_map(|entry| match decide(entry, policy) {
            Decision::GiveUp(record, kind) => Some((record, kind)),
            _ => None,
        })
}

/// Whether a record's listing may be kept between scans: a listed record whose factory does not say its classes are
/// discardable (VST3's `kClassesDiscardable`, "the host does not cache class information").
pub fn cacheable(record: &FileRecord) -> bool {
    match &record.status {
        Status::Listed(contents) => contents.factory_flags & CLASSES_DISCARDABLE == 0,
        _ => true,
    }
}

/// Whether a record's module must stay loaded while any of its plugins lives (VST3's `kComponentNonDiscardable`).
pub fn keep_loaded(record: &FileRecord) -> bool {
    match &record.status {
        Status::Listed(contents) => contents.factory_flags & COMPONENT_NON_DISCARDABLE != 0,
        _ => false,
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

enum Decision<'a> {
    Scan(Pick<'a>),
    Keep,
    GiveUp(&'a FileRecord, GivenUp),
}

fn decide<'a>(entry: &'a DiffEntry, policy: &Policy) -> Decision<'a> {
    match entry {
        DiffEntry::New(file) => Decision::Scan(Pick {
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
            Decision::Scan(scan(file, record, reason, false))
        }
        DiffEntry::Unchanged { file, record } | DiffEntry::Moved { file, record } => {
            unchanged_record(file, record, policy)
        }
        _ => Decision::Keep,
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
) -> Decision<'a> {
    let give_up = |kind| Decision::GiveUp(record, kind);
    match &record.status {
        Status::Listed(_) if !cacheable(record) => {
            Decision::Scan(scan(file, record, Reason::Uncacheable, false))
        }
        Status::Listed(contents) => {
            let suspects = contents.notes.iter().find_map(|note| match note {
                Note::Suspect(observations) => Some(observations.len()),
                _ => None,
            });
            match suspects {
                None => Decision::Keep,
                Some(observations) => {
                    let attempts = u32::try_from(observations).unwrap_or(u32::MAX);
                    if attempts < policy.max_suspect_attempts {
                        Decision::Scan(scan(file, record, Reason::Suspect, true))
                    } else {
                        give_up(GivenUp::Suspected { attempts })
                    }
                }
            }
        }
        Status::Failed(_) | Status::Suspected(_) if record.scanner_version != SCANNER_VERSION => {
            Decision::Scan(scan(file, record, Reason::NewScanner, false))
        }
        Status::Failed(failure) => {
            if failure.attempts < retries(&failure.kind, &policy.retries) {
                let reason = Reason::Retry {
                    attempts: failure.attempts,
                };
                Decision::Scan(scan(file, record, reason, false))
            } else {
                give_up(GivenUp::Failed {
                    kind: failure.kind.clone(),
                    attempts: failure.attempts,
                })
            }
        }
        Status::Suspected(failure) => {
            if failure.attempts < policy.max_suspect_attempts {
                Decision::Scan(scan(file, record, Reason::Suspect, true))
            } else {
                give_up(GivenUp::Suspected {
                    attempts: failure.attempts,
                })
            }
        }
        _ => Decision::Keep,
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
