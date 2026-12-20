use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use tutti_plugin_db::{
    AttemptId, Change, Contents, Crash, Failure, FailureKind, FileRecord, Interruption, Note,
    Observation, Status, Timestamp,
};

use crate::{
    Attempt, ChildResult, DescribeError, Exit, ExitStatus, Phase, Policy, ProbeResult,
    SCANNER_VERSION, WireError,
};

/// What came of one attempt: the value a `Probes` or a recovery hands to the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The file the attempt was at: the row's key.
    pub path: PathBuf,
    /// The attempt.
    pub attempt: AttemptId,
    /// The row to record, or why nothing was learned.
    pub result: Result<Record, NotRecorded>,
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
pub enum NotRecorded {
    /// The child never recorded that it started, so no plugin code ran: the probe's own failure.
    NeverStarted(Exit),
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

impl fmt::Display for NotRecorded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotRecorded::NeverStarted(exit) => {
                write!(f, "the probe never started on the file ({exit:?})")
            }
            NotRecorded::BadResult(_) => f.write_str("the probe's result could not be read"),
            NotRecorded::ResultLost => f.write_str("the probe's result was lost"),
            NotRecorded::Abandoned => f.write_str("the probe lost its parent"),
            NotRecorded::Cancelled => f.write_str("the scan was cancelled"),
            NotRecorded::NotSpawned(why) => write!(f, "the probe could not be started: {why}"),
            NotRecorded::Unreadable(why) => write!(f, "the probe's files could not be read: {why}"),
        }
    }
}

impl Error for NotRecorded {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            NotRecorded::BadResult(error) => Some(error),
            _ => None,
        }
    }
}

impl ProbeResult {
    /// What one attempt came to, given the row the file had before it.
    ///
    /// A pure function of its arguments: no clock, no file, no state. Step one reads what happened off the result,
    /// the phase and the way the process ended, and blames only on evidence: a description in the result file wins over the exit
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
                .map(|described| fold(&self.attempt, described, previous, policy)),
        }
    }

    /// Step one: what the attempt showed.
    fn observe(&self) -> Result<Result<Contents, DescribeError>, NotRecorded> {
        let limit = self.attempt.limit;
        let failed = |kind| {
            Ok(Err(DescribeError {
                kind,
                message: None,
            }))
        };
        let timed_out = || failed(FailureKind::TimedOut { limit });
        match (&self.child_result, self.phase, self.exit) {
            (ChildResult::Unreadable(error), ..) => Err(NotRecorded::BadResult(*error)),
            (ChildResult::Described(contents), phase, exit) => Ok(Ok(with_unload_note(
                contents.clone(),
                self.attempt.id,
                phase,
                exit,
            ))),
            (ChildResult::Failed(failure), ..) => Ok(Err(failure.clone())),
            (ChildResult::Missing, _, Exit::Cancelled) => Err(NotRecorded::Cancelled),
            (ChildResult::Missing, None, exit) => Err(NotRecorded::NeverStarted(exit)),
            (ChildResult::Missing, Some(Phase::Abandoned), _) => Err(NotRecorded::Abandoned),
            (ChildResult::Missing, Some(Phase::Expired), _) => timed_out(),
            (ChildResult::Missing, Some(Phase::Loading), Exit::Exited(status)) => {
                failed(kind_of_exit(status))
            }
            (ChildResult::Missing, Some(Phase::Loading), Exit::KilledAtLimit) => timed_out(),
            (ChildResult::Missing, Some(Phase::Loading), Exit::Unknown) => {
                failed(FailureKind::Interrupted(Interruption::Unknown))
            }
            (ChildResult::Missing, Some(Phase::Unloading), _) => Err(NotRecorded::ResultLost),
        }
    }
}

/// The description with the note an unload that went wrong earns: the listing stays, the note says what happened after.
fn with_unload_note(
    mut contents: Contents,
    attempt: AttemptId,
    phase: Option<Phase>,
    exit: Exit,
) -> Contents {
    match (phase, exit) {
        // The result is written before the unload: a backstop that ran out after it, or a kill at the limit
        // during the unload, is a module that would not let go.
        (Some(Phase::Unloading), Exit::KilledAtLimit) | (Some(Phase::Expired), _) => {
            contents.notes.push(Note::UnloadHung { attempt });
        }
        (Some(Phase::Unloading), Exit::Exited(status))
            if status != ExitStatus::Code(0)
                && matches!(kind_of_exit(status), FailureKind::Crashed(_)) =>
        {
            contents.notes.push(Note::UnloadCrashed { attempt });
        }
        _ => {}
    }
    contents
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

/// Step two: the row the description makes with what the file had.
fn fold(
    attempt: &Attempt,
    described: Result<Contents, DescribeError>,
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
    match described {
        Ok(contents) => Record {
            change: Change::Put(row(attempt, Status::Listed(contents))),
            retry_alone: false,
        },
        Err(DescribeError { kind, message }) => match class(&kind) {
            None => deterministic(attempt, kind, message, previous, policy),
            Some(class) => suspect(attempt, kind, class, message, previous, policy),
        },
    }
}

/// The start of the latest attempt a row records: the row's own, or an observation's (a kept listing keeps the start
/// of the attempt that listed it).
fn newest(row: &FileRecord) -> Timestamp {
    let observations: &[Observation] = match &row.status {
        Status::Listed(contents) => contents
            .notes
            .iter()
            .find_map(|note| match note {
                Note::Suspect(observations) => Some(observations.as_slice()),
                _ => None,
            })
            .unwrap_or_default(),
        Status::Failed(failure) | Status::Suspected(failure) => &failure.observations,
        _ => &[],
    };
    observations
        .iter()
        .map(|o| o.at)
        .fold(row.started, Timestamp::max)
}

fn row(attempt: &Attempt, status: Status) -> FileRecord {
    FileRecord {
        file: attempt.file.clone(),
        started: attempt.started,
        attempt: attempt.id,
        scanner: SCANNER_VERSION,
        status,
    }
}

fn observation(attempt: &Attempt, kind: &FailureKind) -> Observation {
    Observation {
        attempt: attempt.id,
        at: attempt.started,
        kind: kind.clone(),
        alone: attempt.alone,
    }
}

/// How many observations a row keeps: enough for every confirmation and every attempt the policy asks for.
fn observations_cap(policy: &Policy) -> usize {
    const AT_LEAST: usize = 8;
    let wanted = policy.confirmations.max(policy.max_suspect_attempts);
    AT_LEAST.max(usize::try_from(wanted).unwrap_or(usize::MAX))
}

/// `observations` and `latest`, keeping the last `cap`.
fn appended(
    mut observations: Vec<Observation>,
    latest: Observation,
    cap: usize,
) -> Vec<Observation> {
    observations.push(latest);
    let excess = observations.len().saturating_sub(cap);
    observations.drain(..excess);
    observations
}

/// What the file's row says of this fingerprint, when the row is of the same one.
struct History<'a> {
    /// The listing, when the row is one.
    listed: Option<&'a FileRecord>,
    first: Timestamp,
    attempts: u32,
    observations: Vec<Observation>,
}

fn history<'a>(attempt: &Attempt, previous: Option<&'a FileRecord>) -> Option<History<'a>> {
    let row = previous.filter(|row| row.file.fingerprint == attempt.file.fingerprint)?;
    Some(match &row.status {
        Status::Listed(contents) => {
            let observations: Vec<Observation> = contents
                .notes
                .iter()
                .find_map(|note| match note {
                    Note::Suspect(observations) => Some(observations.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            History {
                listed: Some(row),
                first: row.started,
                attempts: u32::try_from(observations.len()).unwrap_or(u32::MAX),
                observations,
            }
        }
        Status::Failed(failure) | Status::Suspected(failure) => History {
            listed: None,
            first: failure.first,
            attempts: failure.attempts,
            observations: failure.observations.clone(),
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
            observations: appended(h.observations, latest, observations_cap(policy)),
            message,
        },
        None => Failure {
            kind,
            first: attempt.started,
            last: attempt.started,
            attempts: 1,
            observations: vec![latest],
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
        Some(h) => (h.listed, h.first, h.attempts, h.observations),
        None => (None, attempt.started, 0, Vec::new()),
    };
    let observations = appended(
        earlier,
        observation(attempt, &kind),
        observations_cap(policy),
    );
    // The run is the trailing observations of this class; the solo ones are those that ran alone.
    let solo = observations
        .iter()
        .rev()
        .take_while(|o| class(&o.kind) == Some(class_of))
        .filter(|o| o.alone)
        .count();
    let solo = u32::try_from(solo).unwrap_or(u32::MAX);
    let attempts = match listed {
        Some(_) => u32::try_from(observations.len()).unwrap_or(u32::MAX),
        None => before.saturating_add(1),
    };
    let failure = |observations| Failure {
        kind: kind.clone(),
        first,
        last: attempt.started,
        attempts,
        observations,
        message: message.clone(),
    };
    let confirmations = policy.confirmations_needed();
    if class_of != Class::Interrupt && solo >= confirmations {
        return Record {
            change: Change::Put(row(attempt, Status::Failed(failure(observations)))),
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
                notes.push(Note::Suspect(observations));
            }
            kept
        }
        None => row(attempt, Status::Suspected(failure(observations))),
    };
    Record {
        change: Change::Put(row),
        retry_alone,
    }
}
