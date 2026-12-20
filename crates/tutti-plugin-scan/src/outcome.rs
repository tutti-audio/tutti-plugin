use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use tutti_plugin_db::{
    AttemptId, Change, Contents, Crash, Failure, FailureKind, FileRecord, Interruption, Lane, Note,
    Observation, Status, Timestamp,
};

use crate::{
    Attempt, Delivery, Ended, ExitStatus, Finding, Phase, Policy, ProbeResult, SCANNER, WireError,
};

/// What came of one attempt: the value a sweep or a recovery hands to the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The file the attempt was at: the row's key.
    pub path: PathBuf,
    /// The attempt.
    pub attempt: AttemptId,
    /// The row to record, or why nothing was learned.
    pub result: Result<Record, Unrecorded>,
}

/// A row to record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// Fold this into the database with `Database::apply`.
    pub change: Change,
    /// Whether to probe the file again now, alone, to confirm a suspicion.
    pub retry_alone: bool,
}

/// Nothing about the plugin was learned: no row, no blame.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unrecorded {
    /// The child never recorded that it started, so no plugin code ran: the probe's own failure.
    NeverStarted(Ended),
    /// The result frame could not be read.
    BadResult(WireError),
    /// The result was written, then its file vanished.
    ResultLost,
    /// The child saw its parent vanish.
    Abandoned,
    /// The parent ended the attempt.
    Cancelled,
    /// The attempt could not be started; the text says why.
    NotSpawned(String),
    /// The attempt's files could not be read; the text says why. They are kept for the next recovery to report.
    Unreadable(String),
}

impl fmt::Display for Unrecorded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unrecorded::NeverStarted(ended) => {
                write!(f, "the probe never started on the file ({ended:?})")
            }
            Unrecorded::BadResult(_) => f.write_str("the probe's result could not be read"),
            Unrecorded::ResultLost => f.write_str("the probe's result was lost"),
            Unrecorded::Abandoned => f.write_str("the probe lost its parent"),
            Unrecorded::Cancelled => f.write_str("the scan was cancelled"),
            Unrecorded::NotSpawned(why) => write!(f, "the probe could not be started: {why}"),
            Unrecorded::Unreadable(why) => write!(f, "the probe's files could not be read: {why}"),
        }
    }
}

impl Error for Unrecorded {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Unrecorded::BadResult(wire) => Some(wire),
            _ => None,
        }
    }
}

impl ProbeResult {
    /// What one attempt came to, given the row the file had before it.
    ///
    /// A pure function of its arguments: no clock, no file, no state. Step one reads what happened off the result,
    /// the phase and the way the process ended, and blames only on evidence: a delivered finding wins over the exit
    /// status and the clock; a child that never recorded that it started, was cancelled or lost its parent blames
    /// nobody. Step two folds that into `previous`: a deterministic failure counts its attempts per kind; a crash,
    /// a timeout or an interruption is a suspect until [`Policy::confirmations`] attempts that ran alone have seen
    /// the same, and an interruption is never confirmed.
    ///
    /// The attempt's own fingerprint is compared with the row's by equality. Folding an attempt the row already
    /// holds ([`FileRecord::contains_attempt`]) gives that row back, so a replayed recovery changes nothing.
    pub fn outcome(&self, previous: Option<&FileRecord>, policy: &Policy) -> Outcome {
        Outcome {
            path: self.attempt.file.path.clone(),
            attempt: self.attempt.id,
            result: self
                .observe()
                .map(|finding| fold(&self.attempt, finding, previous, policy)),
        }
    }

    /// Step one: what the attempt showed.
    fn observe(&self) -> Result<Finding, Unrecorded> {
        let limit = self.attempt.limit;
        let failed = |kind| {
            Ok(Finding::Failed {
                kind,
                message: None,
            })
        };
        let timed_out = || failed(FailureKind::TimedOut { limit });
        match (&self.delivery, self.phase, self.ended) {
            (Delivery::Corrupt(wire), ..) => Err(Unrecorded::BadResult(*wire)),
            (Delivery::Ok(finding), phase, ended) => {
                Ok(with_unload_note(finding, self.attempt.id, phase, ended))
            }
            (Delivery::Missing, _, Ended::Cancelled) => Err(Unrecorded::Cancelled),
            (Delivery::Missing, None, ended) => Err(Unrecorded::NeverStarted(ended)),
            (Delivery::Missing, Some(Phase::Abandoned), _) => Err(Unrecorded::Abandoned),
            (Delivery::Missing, Some(Phase::Expired), _) => timed_out(),
            (Delivery::Missing, Some(Phase::Loading), Ended::Exited(status)) => {
                failed(kind_of_exit(status))
            }
            (Delivery::Missing, Some(Phase::Loading), Ended::KilledAtLimit) => timed_out(),
            (Delivery::Missing, Some(Phase::Loading), Ended::Unknown) => {
                failed(FailureKind::Interrupted(Interruption::Unknown))
            }
            (Delivery::Missing, Some(Phase::Unloading), _) => Err(Unrecorded::ResultLost),
        }
    }
}

/// The finding with the note an unload that went wrong earns: the listing stays, the note says what happened after.
fn with_unload_note(
    finding: &Finding,
    attempt: AttemptId,
    phase: Option<Phase>,
    ended: Ended,
) -> Finding {
    let mut finding = finding.clone();
    if let Finding::Described(contents) = &mut finding {
        match (phase, ended) {
            // The result is written before the unload: a backstop that ran out after it, or a kill at the limit
            // during the unload, is a module that would not let go.
            (Some(Phase::Unloading), Ended::KilledAtLimit) | (Some(Phase::Expired), _) => {
                contents.notes.push(Note::UnloadHung { attempt });
            }
            (Some(Phase::Unloading), Ended::Exited(status))
                if status != ExitStatus::Code(0)
                    && matches!(kind_of_exit(status), FailureKind::Crashed(_)) =>
            {
                contents.notes.push(Note::UnloadCrashed { attempt });
            }
            _ => {}
        }
    }
    finding
}

/// What an exit that nobody asked for means: a signal somebody else sent is an interruption, any other signal or exit
/// code is the plugin's process crashing.
fn kind_of_exit(status: ExitStatus) -> FailureKind {
    /// `SIGHUP`, `SIGINT`, `SIGKILL` and `SIGTERM`: what a user, a shell or the OS sends to end a process.
    const SENT: [i32; 4] = [1, 2, 9, 15];
    /// Windows' `STATUS_CONTROL_C_EXIT`.
    const CONTROL_C: u32 = 0xC000_013A;
    match status {
        ExitStatus::Signal(n) if SENT.contains(&n) => {
            FailureKind::Interrupted(Interruption::Signal(n))
        }
        ExitStatus::Signal(n) => FailureKind::Crashed(Crash::Signal(n)),
        ExitStatus::Code(c) if c.cast_unsigned() == CONTROL_C => {
            FailureKind::Interrupted(Interruption::Signal(2))
        }
        ExitStatus::Code(c) => FailureKind::Crashed(Crash::Exit(c)),
    }
}

/// How alike two suspect failures are: a run of one class is what confirms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Crash,
    Timeout,
    Interrupt,
}

/// The class of a suspect kind; `None` for a deterministic one.
fn class(kind: &FailureKind) -> Option<Class> {
    match kind {
        FailureKind::Crashed(_) => Some(Class::Crash),
        FailureKind::TimedOut { .. } => Some(Class::Timeout),
        FailureKind::Interrupted(_) => Some(Class::Interrupt),
        _ => None,
    }
}

/// Step two: the row the finding makes with what the file had.
fn fold(
    attempt: &Attempt,
    finding: Finding,
    previous: Option<&FileRecord>,
    policy: &Policy,
) -> Record {
    // An attempt the row holds, or one that started before the row's newest evidence, is folded already: a replay
    // of it after later attempts must not overwrite them.
    if let Some(row) =
        previous.filter(|row| row.contains_attempt(attempt.id) || attempt.started < newest(row))
    {
        return Record {
            change: Change::Put(row.clone()),
            retry_alone: false,
        };
    }
    match finding {
        Finding::Described(contents) => Record {
            change: Change::Put(row(attempt, Status::Listed(contents))),
            retry_alone: false,
        },
        Finding::Failed { kind, message } => match class(&kind) {
            None => deterministic(attempt, kind, message, previous, policy),
            Some(class) => suspect(attempt, kind, class, message, previous, policy),
        },
    }
}

/// The start of the latest attempt a row records: the row's own, or an observation's (a kept listing keeps the start
/// of the attempt that listed it).
fn newest(row: &FileRecord) -> Timestamp {
    let seen: &[Observation] = match &row.status {
        Status::Listed(contents) => contents
            .notes
            .iter()
            .find_map(|note| match note {
                Note::Suspect(seen) => Some(seen.as_slice()),
                _ => None,
            })
            .unwrap_or_default(),
        Status::Failed(failure) | Status::Suspected(failure) => &failure.seen,
        _ => &[],
    };
    seen.iter().map(|o| o.at).fold(row.started, Timestamp::max)
}

fn row(attempt: &Attempt, status: Status) -> FileRecord {
    FileRecord {
        file: attempt.file.clone(),
        started: attempt.started,
        attempt: attempt.id,
        scanner: SCANNER,
        status,
    }
}

fn observation(attempt: &Attempt, kind: &FailureKind) -> Observation {
    Observation {
        attempt: attempt.id,
        at: attempt.started,
        kind: kind.clone(),
        lane: attempt.lane,
    }
}

/// How many observations a row keeps: enough for every confirmation and every attempt the policy asks for.
fn seen_cap(policy: &Policy) -> usize {
    const AT_LEAST: usize = 8;
    let wanted = policy.confirmations.max(policy.max_suspect_attempts);
    AT_LEAST.max(usize::try_from(wanted).unwrap_or(usize::MAX))
}

/// `seen` and `latest`, keeping the last `cap`.
fn appended(mut seen: Vec<Observation>, latest: Observation, cap: usize) -> Vec<Observation> {
    seen.push(latest);
    let excess = seen.len().saturating_sub(cap);
    seen.drain(..excess);
    seen
}

/// What the file's row says of this fingerprint, when the row is of the same one.
struct History<'a> {
    /// The listing, when the row is one.
    listed: Option<&'a FileRecord>,
    first: Timestamp,
    attempts: u32,
    seen: Vec<Observation>,
}

fn history<'a>(attempt: &Attempt, previous: Option<&'a FileRecord>) -> Option<History<'a>> {
    let row = previous.filter(|row| row.file.fingerprint == attempt.file.fingerprint)?;
    Some(match &row.status {
        Status::Listed(contents) => {
            let seen: Vec<Observation> = contents
                .notes
                .iter()
                .find_map(|note| match note {
                    Note::Suspect(seen) => Some(seen.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            History {
                listed: Some(row),
                first: row.started,
                attempts: u32::try_from(seen.len()).unwrap_or(u32::MAX),
                seen,
            }
        }
        Status::Failed(failure) | Status::Suspected(failure) => History {
            listed: None,
            first: failure.first,
            attempts: failure.attempts,
            seen: failure.seen.clone(),
        },
        _ => return None,
    })
}

/// A refusal, a malformed file, an incompatible one or an I/O error: the same again is the same fact, so attempts
/// count per kind and a changed file starts over.
fn deterministic(
    attempt: &Attempt,
    kind: FailureKind,
    message: Option<String>,
    previous: Option<&FileRecord>,
    policy: &Policy,
) -> Record {
    let latest = observation(attempt, &kind);
    let same_kind = match previous.map(|row| &row.status) {
        Some(Status::Failed(failure)) if failure.kind == kind => history(attempt, previous),
        _ => None,
    };
    let failure = match same_kind {
        Some(h) => Failure {
            kind,
            first: h.first,
            last: attempt.started,
            attempts: h.attempts.saturating_add(1),
            seen: appended(h.seen, latest, seen_cap(policy)),
            message,
        },
        None => Failure {
            kind,
            first: attempt.started,
            last: attempt.started,
            attempts: 1,
            seen: vec![latest],
            message,
        },
    };
    Record {
        change: Change::Put(row(attempt, Status::Failed(failure))),
        retry_alone: false,
    }
}

/// A crash, a timeout or an interruption: one sighting is never blame. Only attempts that ran alone confirm, since a
/// crash among parallel children can be a neighbour's doing, and an interruption is never confirmed.
fn suspect(
    attempt: &Attempt,
    kind: FailureKind,
    class_of: Class,
    message: Option<String>,
    previous: Option<&FileRecord>,
    policy: &Policy,
) -> Record {
    let prior = history(attempt, previous);
    let (listed, first, before, earlier) = match prior {
        Some(h) => (h.listed, h.first, h.attempts, h.seen),
        None => (None, attempt.started, 0, Vec::new()),
    };
    let seen = appended(earlier, observation(attempt, &kind), seen_cap(policy));
    // The run is the trailing observations of this class; the solo ones are those that ran alone.
    let solo = seen
        .iter()
        .rev()
        .take_while(|o| class(&o.kind) == Some(class_of))
        .filter(|o| o.lane == Lane::Alone)
        .count();
    let solo = u32::try_from(solo).unwrap_or(u32::MAX);
    let attempts = match listed {
        Some(_) => u32::try_from(seen.len()).unwrap_or(u32::MAX),
        None => before.saturating_add(1),
    };
    let failure = |seen| Failure {
        kind: kind.clone(),
        first,
        last: attempt.started,
        attempts,
        seen,
        message: message.clone(),
    };
    let confirmations = policy.confirmations_needed();
    if class_of != Class::Interrupt && solo >= confirmations {
        return Record {
            change: Change::Put(row(attempt, Status::Failed(failure(seen)))),
            retry_alone: false,
        };
    }
    let need = match class_of {
        Class::Interrupt => 1,
        Class::Crash | Class::Timeout => confirmations,
    };
    let retry_alone = attempts < policy.max_suspect_attempts && solo < need;
    let row = match listed {
        // The listing stays, with the streak noted.
        Some(listed) => {
            let mut kept = listed.clone();
            if let Status::Listed(Contents { notes, .. }) = &mut kept.status {
                notes.retain(|note| !matches!(note, Note::Suspect(_)));
                notes.push(Note::Suspect(seen));
            }
            kept
        }
        None => row(attempt, Status::Suspected(failure(seen))),
    };
    Record {
        change: Change::Put(row),
        retry_alone,
    }
}
