use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io;
use std::iter::FusedIterator;
use std::mem;
use std::path::PathBuf;
use std::process::{ChildStdin, ExitStatus as ProcessStatus};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use shared_child::SharedChild;
use tutti_plugin_db::{AttemptId, FileRecord};

use web_time::Instant;

use crate::limits::limit_reached;
use crate::start::start;
use crate::{
    Attempt, Crawl, DescribeError, Exit, ExitStatus, Finished, NotRecorded, Outcome, Pending,
    Presets, Prober, ScanJob, Task, Verdict,
};

/// What the threads of a `Probes` tell it.
#[derive(Debug)]
pub(crate) enum Event {
    /// A child's waiter saw it exit.
    Exited(AttemptId, io::Result<ProcessStatus>),
    /// [`CancelHandle::cancel`](crate::CancelHandle::cancel) was called.
    Cancel,
    /// The [`Scan`](crate::Scan) has something for the thread that drives the `Probes`.
    ScanMessage,
}

/// What a child is started for.
#[derive(Clone, Debug)]
pub(crate) enum Job {
    /// To describe a file for the database.
    Scan(Box<ScanJob>),
    /// To list the presets of a plugin, which the app waits for. It runs alone.
    ListPresets(Box<Crawl>),
}

impl Job {
    /// Whether it runs with no other child running.
    pub(crate) fn is_alone(&self) -> bool {
        match self {
            Job::Scan(job) => job.alone,
            Job::ListPresets(_) => true,
        }
    }

    pub(crate) fn task(&self) -> Task {
        match self {
            Job::Scan(job) => Task::Describe(job.file.clone()),
            Job::ListPresets(crawl) => Task::ListPresets((**crawl).clone()),
        }
    }
}

impl fmt::Display for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Job::Scan(job) => write!(f, "{} ({:?})", job.file.path.display(), job.reason),
            Job::ListPresets(crawl) => write!(f, "the presets of {}", crawl.plugin),
        }
    }
}

/// A child the `Probes` started and has not finished.
#[derive(Debug)]
pub(crate) struct Running {
    pub(crate) attempt: Attempt,
    pub(crate) job: Job,
    pub(crate) child: Arc<SharedChild>,
    /// Held so the child's watcher reads no end of file: it closes when the child is finished.
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) waiter: JoinHandle<()>,
    pub(crate) started: Instant,
    pub(crate) killed: Option<Killed>,
}

/// A kill the `Probes` made: when, and why.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Killed {
    at: Instant,
    exit: Exit,
}

/// The children of a list of jobs: it starts them as there is room, kills those past their limit
/// and turns each that ends into its result.
///
/// Its [`Iterator`] does all of that on the thread that asks. A [`Scan`](crate::Scan) drives one on
/// a thread of its own instead, with [`start_allowed`](Probes::start_allowed),
/// [`check_running_children`](Probes::check_running_children) and [`wait`](Probes::wait), so that
/// the limits hold while nobody asks.
///
/// - **Order.** The files whose `alone` is false are all opened first, in list order, up to
///   [`Prober::parallel`] at a time. The files whose `alone` is true are opened after them, one at
///   a time, with nothing else running: a file that hangs while it is opened alone delays only the
///   other files to be opened alone.
/// - **Confirmation.** A result that asks for it (`retry_alone`) is yielded as any other, so the
///   app can save the first sighting before the confirming child starts. The same file is then
///   opened again alone, against the record that result made, after the files already waiting.
/// - **Threads.** Each running child has a thread, owned by the `Probes` and named
///   `tp-wait-<first 8 hex of the attempt>` (short, because Linux cuts a thread's name at 15
///   bytes), that blocks on the child's exit. The `Probes` joins it when it has the child's result,
///   and a dropped `Probes` joins every one whose child the OS gave back.
/// - **Cancel and drop.** [`CancelHandle::cancel`](crate::CancelHandle::cancel) and dropping the
///   `Probes` give up on every running child the same way: write its `.cancel` marker, kill it, and
///   wait for the OS to give it back for at most `Limits::kill_timeout`. The sentinel is left, so
///   the next recovery reads [`Exit::Cancelled`] and nobody is blamed. A child the OS does not give
///   back in time (stuck in uninterruptible I/O on a hung mount, say) keeps its waiter thread,
///   which is detached and ends by itself when the OS lets the child go: a join could block for
///   ever.
///
/// A plugin's own grandchildren are not killed with it.
#[derive(Debug)]
pub(crate) struct Probes {
    prober: Prober,
    /// The jobs not yet started that may run while others do.
    together: VecDeque<Job>,
    /// The jobs not yet started that run by themselves, once `together` is empty.
    alone: VecDeque<Job>,
    running: Vec<Running>,
    finished: VecDeque<Finished>,
    /// The answer to a [`Job::ListPresets`], or why there is none, once it is over. It yields no
    /// [`Finished`].
    pub(crate) listed: Option<Result<Result<Presets, DescribeError>, NotRecorded>>,
    /// The record each file has after the probes finished so far: the next probe of the file folds
    /// against it.
    records: BTreeMap<PathBuf, FileRecord>,
    /// Cleared by a cancel: nothing more is started to confirm.
    confirm: bool,
    events: Receiver<Event>,
    /// A [`Event::ScanMessage`] was taken where nothing could act on it: the next wait returns at once.
    is_scan_message_pending: bool,
    /// The [`CancelHandle`](crate::CancelHandle) sends on it too for as long as the `Probes` lives.
    event_sender: Arc<Sender<Event>>,
}

impl Probes {
    pub(crate) fn new(prober: &Prober, items: Vec<Job>) -> Probes {
        let (event_sender, events) = mpsc::channel();
        let event_sender = Arc::new(event_sender);
        prober.cancel.listen(&event_sender);
        let (alone, together): (VecDeque<_>, VecDeque<_>) =
            items.into_iter().partition(Job::is_alone);
        Probes {
            prober: prober.clone(),
            together,
            alone,
            running: Vec::new(),
            finished: VecDeque::new(),
            listed: None,
            records: BTreeMap::new(),
            confirm: true,
            events,
            is_scan_message_pending: false,
            event_sender,
        }
    }

    pub(crate) fn prober(&self) -> &Prober {
        &self.prober
    }

    /// Returns what an [`Event::ScanMessage`] is sent on.
    pub(crate) fn events(&self) -> Sender<Event> {
        (*self.event_sender).clone()
    }

    /// Adds jobs to those not yet started.
    pub(crate) fn add_jobs(&mut self, jobs: Vec<Job>) {
        for job in jobs {
            match job.is_alone() {
                true => self.alone.push_back(job),
                false => self.together.push_back(job),
            }
        }
    }

    /// Whether a result waits to be taken.
    pub(crate) fn has_finished_result(&self) -> bool {
        !self.finished.is_empty()
    }

    /// Takes a result there is.
    pub(crate) fn take_finished_result(&mut self) -> Option<Finished> {
        self.finished.pop_front()
    }

    /// Whether nothing runs, waits to start or waits to be taken.
    pub(crate) fn is_out_of_work(&self) -> bool {
        self.running.is_empty()
            && self.together.is_empty()
            && self.alone.is_empty()
            && self.finished.is_empty()
    }

    /// Finishes the children that have exited, gives all up if cancelled, and kills those past
    /// their limit.
    pub(crate) fn check_running_children(&mut self) {
        loop {
            if self.is_to_cancel() {
                self.cancel();
                return;
            }
            // What has already ended is finished before any limit is judged: a child that exited is a result, not a
            // child past its limit.
            while let Ok(event) = self.events.try_recv() {
                match event {
                    Event::Exited(id, status) => self.exited(id, &status),
                    Event::ScanMessage => self.is_scan_message_pending = true,
                    Event::Cancel => {}
                }
            }
            // A cancel that came after the flag was read above had its event drained here: the flag is read again,
            // since the next wait would wait for an event that was already taken.
            if !self.is_to_cancel() {
                break;
            }
        }
        self.enforce_limits(Instant::now());
    }

    /// Waits for a child to exit, a cancel or a wake, until the next limit at most.
    pub(crate) fn wait(&mut self) {
        if mem::take(&mut self.is_scan_message_pending) {
            return;
        }
        // The earliest limit is the receive's own timeout: nothing sleeps, and nothing ticks.
        let event = match self.running.is_empty() {
            true => self.events.recv().map_err(RecvTimeoutError::from),
            false => self.events.recv_timeout(self.next_deadline(Instant::now())),
        };
        match event {
            Ok(Event::Exited(id, status)) => self.exited(id, &status),
            // The flag is what says it: this only ends the wait.
            Ok(Event::Cancel | Event::ScanMessage) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                unreachable!("the probes holds a sender of its own channel")
            }
        }
    }

    /// Takes the next file there is room to start. A file that runs alone waits until every other
    /// file has ended.
    fn next_allowed(&mut self) -> Option<Job> {
        if !self.together.is_empty() {
            // No file that runs alone has started while one of these waits.
            let room = self.running.len() < self.prober.parallel.get();
            return room.then(|| self.together.pop_front()).flatten();
        }
        let room = self.running.is_empty();
        room.then(|| self.alone.pop_front()).flatten()
    }

    /// Starts every file there is room for.
    pub(crate) fn start_allowed(&mut self) {
        while let Some(job) = self.next_allowed() {
            match start(&self.prober, job.clone(), &self.event_sender) {
                Ok(running) => self.running.push(running),
                Err(error) => {
                    let attempt = error.attempt.unwrap_or_else(nil_attempt_id);
                    self.give_up(job, attempt, NotRecorded::NotSpawned(error.to_string()));
                }
            }
        }
    }

    /// Answers a job that never ran.
    fn give_up(&mut self, job: Job, attempt: AttemptId, why: NotRecorded) {
        match job {
            Job::Scan(job) => {
                let finished = not_recorded(job.file.path, attempt, why, Exit::Unknown);
                self.finished.push_back(finished);
            }
            Job::ListPresets(_) => self.listed = Some(Err(why)),
        }
    }

    /// Kills the running children that reached their limit, and gives up on the killed ones the OS
    /// has not given back within `reap`.
    fn enforce_limits(&mut self, now: Instant) {
        let reap = self.prober.limits.kill_timeout;
        for running in &mut self.running {
            // A child that has exited already is not killed at a limit it was past only while nobody asked: its exit is
            // the result, and the event for it is in the queue.
            if running.killed.is_none()
                && limit_reached(running.started, now, running.attempt.limit)
                && matches!(running.child.try_wait(), Ok(None))
            {
                let _ = running.child.kill();
                running.killed = Some(Killed {
                    at: now,
                    exit: Exit::KilledAtLimit,
                });
            }
        }
        let (stuck, running): (Vec<_>, Vec<_>) = mem::take(&mut self.running)
            .into_iter()
            .partition(|r| r.killed.is_some_and(|k| limit_reached(k.at, now, reap)));
        self.running = running;
        for running in stuck {
            let exit = running.killed.map_or(Exit::Unknown, |k| k.exit);
            let output = self.finish(running, exit, ChildEnd::Stuck);
            self.finished.extend(output);
        }
    }

    /// How long until a running child's limit, or the end of the room a killed one has to be given
    /// back.
    fn next_deadline(&self, now: Instant) -> Duration {
        let reap = self.prober.limits.kill_timeout;
        self.running
            .iter()
            .map(|r| {
                let (since, room) = match r.killed {
                    Some(killed) => (killed.at, reap),
                    None => (r.started, r.attempt.limit),
                };
                room.saturating_sub(now.saturating_duration_since(since))
            })
            .min()
            .unwrap_or(Duration::ZERO)
    }

    /// Turns a child that is done (or given up on) into its result: `None` for one that listed
    /// presets, whose answer is in `listed`.
    fn finish(&mut self, running: Running, exit: Exit, child_end: ChildEnd) -> Option<Finished> {
        let Running {
            attempt,
            job,
            child,
            stdin,
            waiter,
            ..
        } = running;
        drop(stdin);
        match child_end {
            // The waiter's last act was to send the exit: it ends at once.
            ChildEnd::Exited => {
                let _ = waiter.join();
            }
            // Detached, with the child: see the type's documentation.
            ChildEnd::Stuck => {
                tracing::debug!(pid = child.id(), "the OS has not given a killed child back")
            }
        }
        let Job::Scan(job) = job else {
            self.listed = Some(self.take_presets(&attempt, exit, child_end));
            return None;
        };
        let path = job.file.path.clone();
        // Before the result is given out: the app may stop before it saves it.
        if let Err(error) = self.prober.dir.record_child_exit(attempt.id, exit) {
            // A recovery then reads this attempt as interrupted.
            tracing::debug!(%error, "how a scan child ended was not recorded");
        }
        let pending = match self.prober.dir.claim(&attempt, exit) {
            Ok((probe, claim)) => {
                let previous = self.records.get(&path).or(job.previous.as_ref());
                let outcome = probe.outcome(&job.file, previous, &self.prober.policy);
                // A child the OS has not given back may still write its state: nothing of the attempt is
                // ours to delete, whether or not its lock happened to be free.
                let claim = match child_end {
                    ChildEnd::Exited => claim,
                    ChildEnd::Stuck => None,
                };
                Pending::new(outcome, claim)
            }
            Err(error) => Pending::new(
                Outcome {
                    path: path.clone(),
                    attempt: attempt.id,
                    result: Err(NotRecorded::Unreadable(error.to_string())),
                },
                None,
            ),
        };
        if let Ok(Verdict {
            record,
            retry_alone,
        }) = &pending.outcome().result
        {
            self.records.insert(path, record.clone());
            if *retry_alone && self.confirm {
                self.alone
                    .push_back(Job::Scan(Box::new(job.retry_alone(record.clone()))));
            }
        }
        Some(Finished { pending, exit })
    }

    /// Reads the presets an attempt's child delivered, or why it delivered none, and deletes the
    /// attempt's files: nothing is to be saved before that.
    fn take_presets(
        &self,
        attempt: &Attempt,
        exit: Exit,
        child_end: ChildEnd,
    ) -> Result<Result<Presets, DescribeError>, NotRecorded> {
        let (evidence, claim) = self
            .prober
            .dir
            .claim::<Presets>(attempt, exit)
            .map_err(|error| NotRecorded::Unreadable(error.to_string()))?;
        // The files of a child the OS has not given back are left for a later recovery, which deletes them.
        if let (ChildEnd::Exited, Some(claim)) = (child_end, claim)
            && let Err(undeleted) = claim.remove()
        {
            tracing::debug!(error = %undeleted.error, "an attempt's files were not deleted");
        }
        evidence.observe()
    }

    /// Gives up on `running`: marks each attempt cancelled, kills each child and waits for the OS
    /// to give them back, for at most `reap` in all. Returns each with its child_end.
    fn stop(&self, mut running: Vec<Running>) -> Vec<(Running, ChildEnd)> {
        let at = Instant::now();
        for r in &mut running {
            // The marker is the evidence that the parent ended the attempt, and the kill writes none: it comes
            // first. If it cannot be written the child is killed all the same.
            let _ = self.prober.dir.mark_cancelled(r.attempt.id);
            let _ = r.child.kill();
            r.killed = Some(Killed {
                at,
                exit: Exit::Cancelled,
            });
        }
        let reap = self.prober.limits.kill_timeout;
        let mut stopped = Vec::new();
        while !running.is_empty() {
            let now = Instant::now();
            if limit_reached(at, now, reap) {
                break;
            }
            let room = reap.saturating_sub(now.saturating_duration_since(at));
            match self.events.recv_timeout(room) {
                Ok(Event::Exited(id, _)) => {
                    if let Some(i) = running.iter().position(|r| r.attempt.id == id) {
                        stopped.push((running.remove(i), ChildEnd::Exited));
                    }
                }
                Ok(Event::Cancel) => {}
                Ok(Event::ScanMessage) => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        stopped.extend(running.into_iter().map(|r| (r, ChildEnd::Stuck)));
        stopped
    }

    /// Whether the handle was cancelled and there is something left to give up.
    pub(crate) fn is_to_cancel(&self) -> bool {
        self.prober.cancel.is_cancelled()
            && !(self.running.is_empty() && self.together.is_empty() && self.alone.is_empty())
    }

    /// The cancel steps: every running probe is given up, every file not started is cancelled.
    fn cancel(&mut self) {
        self.confirm = false;
        let running = mem::take(&mut self.running);
        let stopped = self.stop(running);
        // `stop` takes what comes while it waits, a wake among it.
        self.is_scan_message_pending = true;
        for (running, child_end) in stopped {
            let output = self.finish(running, Exit::Cancelled, child_end);
            self.finished.extend(output);
        }
        let together = mem::take(&mut self.together);
        for job in together.into_iter().chain(mem::take(&mut self.alone)) {
            self.give_up(job, nil_attempt_id(), NotRecorded::Cancelled);
        }
    }

    /// Settles the child whose exit the waiter reported.
    fn exited(&mut self, id: AttemptId, status: &io::Result<ProcessStatus>) {
        // A child that was given up on is not in the list any more.
        let Some(i) = self.running.iter().position(|r| r.attempt.id == id) else {
            return;
        };
        let running = self.running.remove(i);
        let exit = running
            .killed
            .map_or_else(|| exit_of_wait(status), |killed| killed.exit);
        let output = self.finish(running, exit, ChildEnd::Exited);
        self.finished.extend(output);
    }
}

impl Iterator for Probes {
    type Item = Finished;

    /// Starts what there is room for, then blocks until a child ends: its exit, or its limit and
    /// the kill. `None` when nothing is left to start or wait for.
    fn next(&mut self) -> Option<Finished> {
        loop {
            if let Some(output) = self.take_finished_result() {
                return Some(output);
            }
            if self.is_to_cancel() {
                self.cancel();
                continue;
            }
            self.start_allowed();
            self.check_running_children();
            if !self.finished.is_empty() {
                continue;
            }
            if self.running.is_empty() {
                return None;
            }
            self.wait();
        }
    }
}

impl FusedIterator for Probes {}

impl Drop for Probes {
    fn drop(&mut self) {
        let running = mem::take(&mut self.running);
        for (running, child_end) in self.stop(running) {
            // A child the OS gave back has a waiter that ended at once. One it has not is not joined, for a join
            // could block for ever: its waiter is detached and ends by itself when the OS lets the child go.
            if child_end == ChildEnd::Exited {
                let _ = running.waiter.join();
            }
        }
    }
}

/// What became of a child that was stopped or finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildEnd {
    /// The OS gave it back: its waiter has ended.
    Exited,
    /// The OS had not given it back within `reap`: its waiter is detached.
    Stuck,
}

/// The `Exit` a child's exit is: `Unknown` when the wait failed or the status has neither a code
/// nor a signal.
fn exit_of_wait(status: &io::Result<ProcessStatus>) -> Exit {
    status
        .as_ref()
        .ok()
        .and_then(|status| exit_of(*status))
        .map_or(Exit::Unknown, Exit::Exited)
}

/// How a process exited, as the rules name it.
fn exit_of(status: ProcessStatus) -> Option<ExitStatus> {
    signal_of(status)
        .map(ExitStatus::Signal)
        .or_else(|| status.code().map(ExitStatus::Code))
}

/// The signal that ended the process.
#[cfg(unix)]
fn signal_of(status: ProcessStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(&status)
}

/// Windows has no signals: a process ends with a code.
#[cfg(not(unix))]
fn signal_of(_: ProcessStatus) -> Option<i32> {
    None
}

/// The id of an attempt that was never made: all zeros.
pub(crate) fn nil_attempt_id() -> AttemptId {
    AttemptId::from([0; 16])
}

/// A probe that came to nothing, with no sentinel to delete.
pub(crate) fn not_recorded(
    path: PathBuf,
    attempt: AttemptId,
    why: NotRecorded,
    exit: Exit,
) -> Finished {
    Finished {
        pending: Pending::new(
            Outcome {
                path,
                attempt,
                result: Err(why),
            },
            None,
        ),
        exit,
    }
}

#[cfg(test)]
mod tests;
