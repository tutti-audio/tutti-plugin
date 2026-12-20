use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::iter::FusedIterator;
use std::mem;
use std::path::PathBuf;
use std::process::{ChildStdin, ExitStatus as ProcessStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, atomic::AtomicBool, atomic::Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use shared_child::SharedChild;
use tutti_plugin_db::{AttemptId, FileRecord};
use tutti_plugin_scan::{
    Attempt, Exit, ExitStatus, NotRecorded, Outcome, Pending, Record, ScanJob,
};
use web_time::Instant;

use crate::limits::limit_reached;
use crate::start::start;
use crate::{ChildHandle, ProbeOutput, Prober};

/// What the threads of a `Probes` tell it.
#[derive(Debug)]
pub(crate) enum Event {
    /// A child's waiter saw it exit.
    Exited(AttemptId, io::Result<ProcessStatus>),
    /// [`CancelHandle::cancel`] was called.
    Cancel,
}

/// A child the `Probes` started and has not finished.
#[derive(Debug)]
pub(crate) struct Running {
    pub(crate) attempt: Attempt,
    pub(crate) item: ScanJob,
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

/// A blocking iterator over the probes of a list of files, in the order they end.
///
/// [`next`](Iterator::next) starts what the alone rule allows, then blocks until a probe ends: a child's exit, or its
/// limit and the kill, and after a kill at most [`Limits::kill_timeout`](crate::Limits::kill_timeout) more. It returns `None` when
/// nothing is left to start or wait for, and keeps returning `None`. Run it on a thread of the app's own, never a UI
/// thread; an async app wraps the iteration in `spawn_blocking` or a thread that sends on a channel. The limits are
/// judged inside `next`, so a probe is killed at its limit while `next` waits, not while the app is away from it.
///
/// - **Alone.** A file whose `alone` is false runs while others do, up to [`Prober::parallel`]. A file whose
///   `alone` is true starts only when nothing else runs, and nothing else starts while it does: an `alone` file at
///   the head of the list holds the later ones back.
/// - **Confirmation.** A result that asks for it (`retry_alone`) is yielded first, so the app can save the first
///   sighting before the confirming probe starts, and then the same file is probed again alone, against the row that
///   result made.
/// - **Threads.** Each running child has a thread, owned by the `Probes` and named `tp-wait-<first 8 hex of the
///   attempt>` (short, because Linux cuts a thread's name at 15 bytes), that blocks on the child's exit. The `Probes`
///   joins it when it has the child's result, and a dropped `Probes` joins every one whose child the OS gave back.
/// - **Cancel and drop.** [`CancelHandle::cancel`] and dropping the `Probes` give up on every running child the same way:
///   write its `.cancel` marker, kill it, and wait for the OS to give it back for at most `Limits::kill_timeout`. The
///   sentinel is left, so the next [`recover`](tutti_plugin_scan::recover) reads
///   [`Exit::Cancelled`](tutti_plugin_scan::Exit) and nobody is blamed. A child the OS does not give back in time
///   is a [`ChildHandle`] on the result of a cancelled `Probes`, with no sentinel to delete. On a dropped `Probes` there is nobody to
///   hand it to, and its waiter thread is the one thing not joined (a join could block for ever on a process the OS
///   will not release): it is detached, and ends by itself when the OS lets the child go.
///
/// A plugin's own grandchildren are not killed with it.
#[derive(Debug)]
pub struct Probes {
    prober: Prober,
    queue: VecDeque<ScanJob>,
    running: Vec<Running>,
    finished: VecDeque<ProbeOutput>,
    /// The row each file has after the probes finished so far: the next probe of the file folds against it.
    rows: BTreeMap<PathBuf, FileRecord>,
    confirm: bool,
    cancelled: Arc<AtomicBool>,
    events: Receiver<Event>,
    event_sender: Sender<Event>,
}

/// Asks a [`Probes`] to stop. It is `Clone`, `Send` and `Sync`: a UI cancels from its own thread.
#[derive(Clone, Debug)]
pub struct CancelHandle {
    cancelled: Arc<AtomicBool>,
    event_sender: Sender<Event>,
}

impl CancelHandle {
    /// Asks the `Probes` to stop and returns at once; a `next` that is blocked returns. Every running probe is then
    /// given up and yielded as [`NotRecorded::Cancelled`] (a probe that had delivered its result first is still
    /// described), then every file not started is, with [`Exit::Unknown`], and then `None`. A cancelled `Probes`
    /// records nothing about any plugin. Calling it once the `Probes` has ended or was dropped does nothing.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        // A `Probes` that is gone has nobody to wake.
        let _ = self.event_sender.send(Event::Cancel);
    }
}

impl Probes {
    pub(crate) fn new(prober: &Prober, items: Vec<ScanJob>, confirm: bool) -> Probes {
        let (event_sender, events) = mpsc::channel();
        Probes {
            prober: prober.clone(),
            queue: items.into(),
            running: Vec::new(),
            finished: VecDeque::new(),
            rows: BTreeMap::new(),
            confirm,
            cancelled: Arc::new(AtomicBool::new(false)),
            events,
            event_sender,
        }
    }

    /// A handle that cancels this `Probes` from another thread.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle {
            cancelled: Arc::clone(&self.cancelled),
            event_sender: self.event_sender.clone(),
        }
    }

    /// Starts every file the `alone` rule allows, in list order.
    fn start_allowed(&mut self) {
        while let Some(alone) = self.queue.front().map(|item| item.alone) {
            let room = if alone {
                self.running.is_empty()
            } else {
                self.running.len() < self.prober.parallel.get()
                    && self.running.iter().all(|r| !r.attempt.alone)
            };
            if !room {
                break;
            }
            let Some(item) = self.queue.pop_front() else {
                break;
            };
            let path = item.file.path.clone();
            match start(&self.prober, item, &self.event_sender) {
                Ok(running) => self.running.push(running),
                Err(error) => {
                    let attempt = error.attempt.unwrap_or_else(nil_attempt_id);
                    self.finished.push_back(not_recorded(
                        path,
                        attempt,
                        NotRecorded::NotSpawned(error.to_string()),
                        Exit::Unknown,
                    ));
                }
            }
        }
    }

    /// Kills the running children that reached their limit, and gives up on the killed ones the OS has not given
    /// back within `reap`.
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
        let (given_up, running): (Vec<_>, Vec<_>) = mem::take(&mut self.running)
            .into_iter()
            .partition(|r| r.killed.is_some_and(|k| limit_reached(k.at, now, reap)));
        self.running = running;
        for running in given_up {
            let exit = running.killed.map_or(Exit::Unknown, |k| k.exit);
            let output = self.finish(running, exit, ChildEnd::Stuck);
            self.finished.push_back(output);
        }
    }

    /// How long until a running child's limit, or the end of the room a killed one has to be given back.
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

    /// Turns a child that is done (or given up on) into its result.
    fn finish(&mut self, running: Running, exit: Exit, child_end: ChildEnd) -> ProbeOutput {
        let Running {
            attempt,
            item,
            child,
            stdin,
            waiter,
            ..
        } = running;
        drop(stdin);
        let child_handle = match child_end {
            ChildEnd::Stuck => Some(ChildHandle::new(child, waiter)),
            ChildEnd::Exited => {
                // The waiter's last act was to send the exit: it ends at once.
                let _ = waiter.join();
                None
            }
        };
        let path = item.file.path.clone();
        let pending = match self.prober.dir.claim(&attempt, exit) {
            Ok((probe, claim)) => {
                let previous = self.rows.get(&path).or(item.previous.as_ref());
                let outcome = probe.outcome(previous, &self.prober.policy);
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
        if let Ok(Record { row, retry_alone }) = &pending.outcome().result {
            self.rows.insert(path, row.clone());
            if *retry_alone && self.confirm {
                self.queue.push_front(item.retry_alone(row.clone()));
            }
        }
        ProbeOutput {
            pending,
            exit,
            child_handle,
        }
    }

    /// Gives up on `running`: marks each attempt cancelled, kills each child and waits for the OS to give them back,
    /// for at most `reap` in all. Returns each with its child_end.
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
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        stopped.extend(running.into_iter().map(|r| (r, ChildEnd::Stuck)));
        stopped
    }

    /// The cancel steps: every running probe is given up, every file not started is cancelled.
    fn cancel(&mut self) {
        self.confirm = false;
        let running = mem::take(&mut self.running);
        for (running, child_end) in self.stop(running) {
            let output = self.finish(running, Exit::Cancelled, child_end);
            self.finished.push_back(output);
        }
        for item in mem::take(&mut self.queue) {
            self.finished.push_back(not_recorded(
                item.file.path,
                nil_attempt_id(),
                NotRecorded::Cancelled,
                Exit::Unknown,
            ));
        }
    }

    /// Settles the child whose exit the waiter reported.
    fn exited(&mut self, id: AttemptId, status: &io::Result<ProcessStatus>) {
        // A child that was given up on is not in the list: its child_handle has it.
        let Some(i) = self.running.iter().position(|r| r.attempt.id == id) else {
            return;
        };
        let running = self.running.remove(i);
        let exit = running
            .killed
            .map_or_else(|| exit_of_wait(status), |killed| killed.exit);
        let output = self.finish(running, exit, ChildEnd::Exited);
        self.finished.push_back(output);
    }
}

impl Iterator for Probes {
    type Item = ProbeOutput;

    fn next(&mut self) -> Option<ProbeOutput> {
        loop {
            if let Some(output) = self.finished.pop_front() {
                return Some(output);
            }
            if self.cancelled.swap(false, Ordering::SeqCst) {
                self.cancel();
                continue;
            }
            self.start_allowed();
            // What has already ended is finished before any limit is judged: a child that exited while the app was
            // away from `next` is a result, not a child past its limit.
            while let Ok(event) = self.events.try_recv() {
                if let Event::Exited(id, status) = event {
                    self.exited(id, &status);
                }
            }
            // A cancel that came after the flag was read above had its event drained here: the flag is read again,
            // since the receive below would wait for an event that was already taken.
            if self.cancelled.load(Ordering::SeqCst) {
                continue;
            }
            self.enforce_limits(Instant::now());
            if !self.finished.is_empty() {
                continue;
            }
            if self.running.is_empty() {
                return None;
            }
            // The earliest limit is the receive's own timeout: nothing sleeps, and nothing ticks.
            let room = self.next_deadline(Instant::now());
            match self.events.recv_timeout(room) {
                Ok(Event::Exited(id, status)) => self.exited(id, &status),
                Ok(Event::Cancel) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    unreachable!("the probes holds a sender of its own channel")
                }
            }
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
    /// The OS had not given it back within `reap`: its waiter goes with the [`ChildHandle`].
    Stuck,
}

/// The `Exit` a child's exit is: `Unknown` when the wait failed or the status has neither a code nor a signal.
fn exit_of_wait(status: &io::Result<ProcessStatus>) -> Exit {
    status
        .as_ref()
        .ok()
        .and_then(|status| exit_of(*status))
        .map_or(Exit::Unknown, Exit::Exited)
}

/// How a process exited, as scan names it.
fn exit_of(status: ProcessStatus) -> Option<ExitStatus> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return Some(ExitStatus::Signal(signal));
        }
    }
    status.code().map(ExitStatus::Code)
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
) -> ProbeOutput {
    ProbeOutput {
        pending: Pending::new(
            Outcome {
                path,
                attempt,
                result: Err(why),
            },
            None,
        ),
        exit,
        child_handle: None,
    }
}
