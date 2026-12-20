use std::fmt;

use tutti_plugin_db::{DiffEntry, FailureKind, FileRecord, Note, PluginFile, Status};

use crate::{Policy, Retries, SCANNER};

/// `kClassesDiscardable` of VST3's `PFactoryInfo::FactoryFlags`: the host does not cache the class information.
const CLASSES_DISCARDABLE: u32 = 1 << 0;
/// `kComponentNonDiscardable`: the module stays loaded while any of its components lives.
const COMPONENT_NON_DISCARDABLE: u32 = 1 << 3;

/// One file to probe, with what the accounting needs of it, by value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToScan {
    /// The file as the search found it.
    pub file: PluginFile,
    /// Why it is probed.
    pub why: Why,
    /// The row the file had, when it had one.
    pub previous: Option<FileRecord>,
    /// Whether to probe it with no other probe running.
    pub alone: bool,
}

/// Why a file is probed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// No row had its path.
    New,
    /// The file changed since its row was written.
    Changed,
    /// Its listing may not be cached: it is probed on every scan.
    Uncacheable,
    /// Suspected of crashing or hanging: probed alone.
    Suspect,
    /// A failure that may be mended: the attempts so far.
    Retry {
        /// The attempts the row records.
        attempts: u32,
    },
    /// Its row was written by another scanner revision.
    NewScanner,
    /// The app asked for it ([`ToScan::forced`]).
    Forced,
}

impl ToScan {
    /// The app's "rescan this plugin": the entry's file, probed whatever its row says.
    ///
    /// `None` for an entry with no file on disk: [`DiffEntry::Removed`], `NotSearched` and `InSkippedFolder`. This is also the
    /// way past a blind spot of the fingerprint, a same-size update that kept its times.
    pub fn forced(entry: &DiffEntry) -> Option<ToScan> {
        let (file, previous) = match entry {
            DiffEntry::New(file) => (file, None),
            DiffEntry::Changed { file, row }
            | DiffEntry::Unchanged { file, row }
            | DiffEntry::Moved { file, row } => (file, Some(row.clone())),
            _ => return None,
        };
        Some(ToScan {
            file: file.clone(),
            why: Why::Forced,
            previous,
            alone: false,
        })
    }

    /// The same file again, alone, against the row its first sighting made: the confirming re-probe.
    pub fn alone_after(self, row: FileRecord) -> ToScan {
        ToScan {
            alone: true,
            previous: Some(row),
            ..self
        }
    }
}

/// Why a file is not probed again.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LeftKind {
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

impl fmt::Display for LeftKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LeftKind::Failed { kind, attempts } => {
                write!(f, "{kind} ({attempts} attempts, not tried again)")
            }
            LeftKind::Suspected { attempts } => {
                write!(f, "suspected ({attempts} attempts, not tried again)")
            }
        }
    }
}

/// What to probe: the policy's reading of what [`Database::diff`](tutti_plugin_db::Database::diff) found.
///
/// A pure function of the entries and the policy; it reads no file. It picks, in entry order:
///
/// | DiffEntry | Row | Picked as |
/// |---|---|---|
/// | `New` | | [`Why::New`] |
/// | `Changed` | listed and [cacheable](cacheable), or failed or suspected | [`Why::Changed`] |
/// | `Changed`, `Unchanged`, `Moved` | listed, not cacheable | [`Why::Uncacheable`] |
/// | `Unchanged`, `Moved` | listed with a suspect note, fewer than [`Policy::max_suspect_attempts`] observations | [`Why::Suspect`], alone |
/// | `Unchanged`, `Moved` | failed or suspected by another [`SCANNER`] revision | [`Why::NewScanner`] |
/// | `Unchanged`, `Moved` | failed, fewer attempts than its kind's [`Retries`] | [`Why::Retry`] |
/// | `Unchanged`, `Moved` | suspected, fewer than [`Policy::max_suspect_attempts`] | [`Why::Suspect`], alone |
///
/// Any other entry is not picked; [`left_unscanned`] lists the ones that a budget ran out for. Nothing here applies
/// anything: the app applies [`DiffEntry::change`](tutti_plugin_db::DiffEntry::change) and each recorded outcome.
pub fn to_scan<'a>(
    entries: &'a [DiffEntry],
    policy: &'a Policy,
) -> impl Iterator<Item = ToScan> + 'a {
    entries
        .iter()
        .filter_map(|entry| match decide(entry, policy) {
            Decision::Scan(pick) => Some(pick.into_to_scan()),
            _ => None,
        })
}

/// What [`to_scan`] leaves for want of attempts, each with its reason: the budgets are the one part an app cannot
/// recompute from the entries.
pub fn left_unscanned<'a>(
    entries: &'a [DiffEntry],
    policy: &'a Policy,
) -> impl Iterator<Item = (&'a FileRecord, LeftKind)> + 'a {
    entries
        .iter()
        .filter_map(|entry| match decide(entry, policy) {
            Decision::Left(row, kind) => Some((row, kind)),
            _ => None,
        })
}

/// Whether a row's listing may be kept between scans: a listed row whose factory does not say its classes are
/// discardable (VST3's `kClassesDiscardable`, "the host does not cache class information").
pub fn cacheable(row: &FileRecord) -> bool {
    match &row.status {
        Status::Listed(contents) => contents.factory_flags & CLASSES_DISCARDABLE == 0,
        _ => true,
    }
}

/// Whether a row's module must stay loaded while any of its plugins lives (VST3's `kComponentNonDiscardable`).
pub fn keep_loaded(row: &FileRecord) -> bool {
    match &row.status {
        Status::Listed(contents) => contents.factory_flags & COMPONENT_NON_DISCARDABLE != 0,
        _ => false,
    }
}

/// What `decide` picked of an entry, by reference.
struct Pick<'a> {
    file: &'a PluginFile,
    previous: Option<&'a FileRecord>,
    why: Why,
    alone: bool,
}

impl Pick<'_> {
    fn into_to_scan(self) -> ToScan {
        ToScan {
            file: self.file.clone(),
            why: self.why,
            previous: self.previous.cloned(),
            alone: self.alone,
        }
    }
}

enum Decision<'a> {
    Scan(Pick<'a>),
    Keep,
    Left(&'a FileRecord, LeftKind),
}

fn decide<'a>(entry: &'a DiffEntry, policy: &Policy) -> Decision<'a> {
    match entry {
        DiffEntry::New(file) => Decision::Scan(Pick {
            file,
            previous: None,
            why: Why::New,
            alone: false,
        }),
        DiffEntry::Changed { file, row } => {
            let why = if is_listed(row) && !cacheable(row) {
                Why::Uncacheable
            } else {
                Why::Changed
            };
            Decision::Scan(scan(file, row, why, false))
        }
        DiffEntry::Unchanged { file, row } | DiffEntry::Moved { file, row } => {
            settled(file, row, policy)
        }
        _ => Decision::Keep,
    }
}

fn is_listed(row: &FileRecord) -> bool {
    matches!(row.status, Status::Listed(_))
}

fn scan<'a>(file: &'a PluginFile, row: &'a FileRecord, why: Why, alone: bool) -> Pick<'a> {
    Pick {
        file,
        previous: Some(row),
        why,
        alone,
    }
}

/// A file the search found as its row has it.
fn settled<'a>(file: &'a PluginFile, row: &'a FileRecord, policy: &Policy) -> Decision<'a> {
    let left = |kind| Decision::Left(row, kind);
    match &row.status {
        Status::Listed(_) if !cacheable(row) => {
            Decision::Scan(scan(file, row, Why::Uncacheable, false))
        }
        Status::Listed(contents) => {
            let streak = contents.notes.iter().find_map(|note| match note {
                Note::Suspect(seen) => Some(seen.len()),
                _ => None,
            });
            match streak {
                None => Decision::Keep,
                Some(seen) => {
                    let attempts = u32::try_from(seen).unwrap_or(u32::MAX);
                    if attempts < policy.max_suspect_attempts {
                        Decision::Scan(scan(file, row, Why::Suspect, true))
                    } else {
                        left(LeftKind::Suspected { attempts })
                    }
                }
            }
        }
        Status::Failed(_) | Status::Suspected(_) if row.scanner != SCANNER => {
            Decision::Scan(scan(file, row, Why::NewScanner, false))
        }
        Status::Failed(failure) => {
            if failure.attempts < retries(&failure.kind, &policy.retries) {
                let why = Why::Retry {
                    attempts: failure.attempts,
                };
                Decision::Scan(scan(file, row, why, false))
            } else {
                left(LeftKind::Failed {
                    kind: failure.kind.clone(),
                    attempts: failure.attempts,
                })
            }
        }
        Status::Suspected(failure) => {
            if failure.attempts < policy.max_suspect_attempts {
                Decision::Scan(scan(file, row, Why::Suspect, true))
            } else {
                left(LeftKind::Suspected {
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
