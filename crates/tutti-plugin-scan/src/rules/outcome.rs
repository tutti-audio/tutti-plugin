use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use tutti_plugin_db::{
    AttemptId, Contents, Crash, Failure, FailureKind, FileRecord, Interruption, Note, Observation,
    PluginFile, Status, Timestamp,
};

use crate::{
    Attempt, ChildResult, DescribeError, Evidence, Exit, ExitStatus, FrameError, Phase, Policy,
    SCANNER_VERSION, Task,
};

/// What came of one attempt: the value a `Probes` or a recovery hands to the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// The file the attempt was at: the record's key.
    pub(crate) path: PathBuf,
    /// The attempt.
    pub(crate) attempt: AttemptId,
    /// The record to record, or why nothing was learned.
    pub(crate) result: Result<Verdict, NotRecorded>,
}

/// A record to record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Verdict {
    /// Insert this into the database with `Database::insert`.
    pub(crate) record: FileRecord,
    /// Whether to probe the file again now, alone, to confirm a suspicion.
    pub(crate) retry_alone: bool,
}

/// Nothing about the plugin was learned: no record, no blame.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum NotRecorded {
    /// The child never recorded that it started, so no plugin code ran: the probe's own failure.
    NeverStarted(Exit),
    /// The result frame could not be read.
    BadResult(FrameError),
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

impl Evidence {
    /// What one attempt to describe `file`, the one in its task, came to, given the record the file had before it.
    ///
    /// A pure function of its arguments: no clock, no file, no state. Step one reads what happened off the result,
    /// the phase and the way the process ended, and blames only on evidence: a description in the result file wins over
    /// the exit status and the clock; a child that never recorded that it started, was cancelled or lost its parent
    /// blames nobody. Step two folds that into `previous`: a deterministic failure counts its attempts per kind; a
    /// crash, a timeout or an interruption is a suspect until [`Policy::confirmations`] attempts that ran alone have
    /// seen the same, and an interruption is never confirmed.
    ///
    /// The attempt's own fingerprint is compared with the record's by equality. Folding an attempt the record already
    /// holds ([`FileRecord::contains_attempt`]) gives that record back. The attempts' times are not compared: the wall
    /// clock may have been ahead when the record was made. A recovered attempt is folded with
    /// [`recovered_outcome`](Self::recovered_outcome).
    pub(crate) fn outcome(
        &self,
        file: &PluginFile,
        previous: Option<&FileRecord>,
        policy: &Policy,
    ) -> Outcome {
        debug_assert_eq!(self.attempt.task, Task::Describe(file.clone()));
        Outcome {
            path: file.path.clone(),
            attempt: self.attempt.id,
            result: self.observe().map(|described| {
                let described = described.map(|mut contents| {
                    self.note_what_followed(&mut contents);
                    contents
                });
                fold(&self.attempt, file, described, previous, policy)
            }),
        }
    }

    /// [`outcome`](Self::outcome) for an attempt that an earlier run left behind, which may be older than what the
    /// file's record says: one that started before the record's newest evidence gives that record back, so a recovery
    /// after later attempts does not overwrite them.
    pub(crate) fn recovered_outcome(
        &self,
        file: &PluginFile,
        previous: Option<&FileRecord>,
        policy: &Policy,
    ) -> Outcome {
        let mut outcome = self.outcome(file, previous, policy);
        let later = previous.filter(|record| self.attempt.started < newest(record));
        if let (Some(record), Ok(verdict)) = (later, &mut outcome.result) {
            *verdict = Verdict {
                record: record.clone(),
                retry_alone: false,
            };
        }
        outcome
    }

    /// Says in `contents` what went wrong after the plugins were listed: the listing stays.
    fn note_what_followed(&self, contents: &mut Contents) {
        let attempt = self.attempt.id;
        let limit = self.attempt.limit;
        // The child writes the listing with this note, and again without it once the plugin has said what it replaces.
        let unread = contents.notes.iter_mut().find_map(|note| match note {
            Note::ReplacesUnread { kind, message }
                if matches!(kind, FailureKind::Interrupted(_)) =>
            {
                Some((kind, message))
            }
            _ => None,
        });
        if let Some((kind, message)) = unread {
            *kind = match (self.phase, self.exit) {
                (Some(Phase::Expired), _) | (Some(Phase::Loading), Exit::KilledAtLimit) => {
                    FailureKind::TimedOut { limit }
                }
                (Some(Phase::Loading), Exit::Exited(status)) => kind_of_exit(status),
                _ => return,
            };
            *message = kind.to_string();
            return;
        }
        match (self.phase, self.exit) {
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
    }
}

impl<T: Clone> Evidence<T> {
    /// Step one: what the attempt showed.
    pub(crate) fn observe(&self) -> Result<Result<T, DescribeError>, NotRecorded> {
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
            (ChildResult::Described(described), ..) => Ok(Ok(described.clone())),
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

/// Step two: the record the description makes with what the file had.
fn fold(
    attempt: &Attempt,
    file: &PluginFile,
    described: Result<Contents, DescribeError>,
    previous: Option<&FileRecord>,
    policy: &Policy,
) -> Verdict {
    // An attempt the record holds is folded already.
    if let Some(record) = previous.filter(|record| record.contains_attempt(attempt.id)) {
        return Verdict {
            record: record.clone(),
            retry_alone: false,
        };
    }
    match described {
        Ok(contents) => Verdict {
            record: record(attempt, file, Status::Listed(contents)),
            retry_alone: false,
        },
        Err(DescribeError { kind, message }) => match class(&kind) {
            None => deterministic(attempt, file, kind, message, previous, policy),
            Some(class) => suspect(attempt, file, kind, class, message, previous, policy),
        },
    }
}

/// The start of the latest attempt a record records: the record's own, or an observation's (a kept listing keeps the
/// start of the attempt that listed it).
fn newest(record: &FileRecord) -> Timestamp {
    let observations: &[Observation] = match &record.status {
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
        .fold(record.started, Timestamp::max)
}

fn record(attempt: &Attempt, file: &PluginFile, status: Status) -> FileRecord {
    FileRecord {
        file: file.clone(),
        started: attempt.started,
        attempt: attempt.id,
        scanner_version: SCANNER_VERSION,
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

/// How many observations a record keeps: enough for every confirmation and every attempt the policy asks for.
fn observations_cap(policy: &Policy) -> usize {
    const AT_LEAST: usize = 8;
    let needed = policy.confirmations.max(policy.max_suspect_attempts);
    AT_LEAST.max(usize::try_from(needed).unwrap_or(usize::MAX))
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

/// What the file's record says of this fingerprint, when the record is of the same one.
struct History<'a> {
    /// The listing, when the record is one.
    listed: Option<&'a FileRecord>,
    first: Timestamp,
    attempts: u32,
    observations: Vec<Observation>,
}

fn history<'a>(file: &PluginFile, previous: Option<&'a FileRecord>) -> Option<History<'a>> {
    let record = previous.filter(|record| record.file.fingerprint == file.fingerprint)?;
    Some(match &record.status {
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
                listed: Some(record),
                first: record.started,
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
    file: &PluginFile,
    kind: FailureKind,
    message: Option<String>,
    previous: Option<&FileRecord>,
    policy: &Policy,
) -> Verdict {
    let latest = observation(attempt, &kind);
    let same_kind = match previous.map(|record| &record.status) {
        Some(Status::Failed(failure)) if failure.kind == kind => history(file, previous),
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
    Verdict {
        record: record(attempt, file, Status::Failed(failure)),
        retry_alone: false,
    }
}

/// A crash, a timeout or an interruption: one sighting is never blame. Only attempts that ran alone confirm, since a
/// crash among parallel children can be a neighbour's doing, and an interruption is never confirmed.
fn suspect(
    attempt: &Attempt,
    file: &PluginFile,
    kind: FailureKind,
    class_of: Class,
    message: Option<String>,
    previous: Option<&FileRecord>,
    policy: &Policy,
) -> Verdict {
    let prior = history(file, previous);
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
        return Verdict {
            record: record(attempt, file, Status::Failed(failure(observations))),
            retry_alone: false,
        };
    }
    let need = match class_of {
        Class::Interrupt => 1,
        Class::Crash | Class::Timeout => confirmations,
    };
    let retry_alone = attempts < policy.max_suspect_attempts && solo < need;
    let record = match listed {
        // The listing stays, with the streak noted.
        Some(listed) => {
            let mut kept = listed.clone();
            if let Status::Listed(Contents { notes, .. }) = &mut kept.status {
                notes.retain(|note| !matches!(note, Note::Suspect(_)));
                notes.push(Note::Suspect(observations));
            }
            kept
        }
        None => record(attempt, file, Status::Suspected(failure(observations))),
    };
    Verdict {
        record,
        retry_alone,
    }
}

#[cfg(test)]
mod tests;
