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
use tutti_plugin_db::{AttemptId, Change, FileRecord, Lane};
use tutti_plugin_scan::{Attempt, Ended, ExitStatus, Outcome, Pending, Record, ToScan, Unrecorded};
use web_time::Instant;

use crate::limits::limit_reached;
use crate::start::start;
use crate::{Probed, Prober, Reaper};

/// What a sweep's threads tell it.
#[derive(Debug)]
pub(crate) enum Event {
    /// A child's waiter saw it exit.
    Exited(AttemptId, io::Result<ProcessStatus>),
    /// [`Canceller::cancel`] was called.
    Cancel,
}

/// A child the sweep started and has not settled.
#[derive(Debug)]
pub(crate) struct Running {
    pub(crate) attempt: Attempt,
    pub(crate) item: ToScan,
    pub(crate) child: Arc<SharedChild>,
    /// Held so the child's watcher reads no end of file: it closes when the child is settled.
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) waiter: JoinHandle<()>,
    pub(crate) started: Instant,
    pub(crate) killed: Option<Killed>,
}

/// A kill the sweep made: when, and why.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Killed {
    at: Instant,
    ended: Ended,
}

/// A blocking iterator over the probes of a list of files, in the order they end.
///
/// [`next`](Iterator::next) starts what the lanes allow, then blocks until a probe ends: a child's exit, or its
/// limit and the kill, and after a kill at most [`Limits::reap`](crate::Limits::reap) more. It returns `None` when
/// nothing is left to start or wait for, and keeps returning `None`. Run it on a thread of the app's own, never a UI
/// thread; an async app wraps the iteration in `spawn_blocking` or a thread that sends on a channel. The limits are
/// judged inside `next`, so a probe is killed at its limit while `next` waits, not while the app is away from it.
///
/// - **Lanes.** A file whose lane is [`Shared`](Lane::Shared) runs while others do, up to
///   [`Prober::parallel`]. A file whose lane is [`Alone`](Lane::Alone) starts only when nothing else runs, and
///   nothing else starts while it does: an `Alone` file at the head of the list holds the later ones back.
/// - **Confirmation.** A result that asks for it (`retry_alone`) is yielded first, so the app can save the first
///   sighting before the confirming probe starts, and then the same file is probed again alone, against the row that
///   result made.
/// - **Threads.** Each running child has a thread, owned by the sweep and named `tp-wait-<first 8 hex of the
///   attempt>` (short, because Linux cuts a thread's name at 15 bytes), that blocks on the child's exit. The sweep
///   joins it when it has the child's result, and a dropped sweep joins every one whose child the OS gave back.
/// - **Cancel and drop.** [`Canceller::cancel`] and dropping the sweep give up on every running child the same way:
///   write its `.cancel` marker, kill it, and wait for the OS to give it back for at most `Limits::reap`. The
///   sentinel is left, so the next [`recover`](tutti_plugin_scan::recover) reads
///   [`Ended::Cancelled`](tutti_plugin_scan::Ended) and nobody is blamed. A child the OS does not give back in time
///   is a [`Reaper`] on a cancelled sweep's result, with no sentinel to delete. On a dropped sweep there is nobody to
///   hand it to, and its waiter thread is the one thing not joined (a join could block for ever on a process the OS
///   will not release): it is detached, and ends by itself when the OS lets the child go.
///
/// A plugin's own grandchildren are not killed with it.
#[derive(Debug)]
pub struct Sweep {
    prober: Prober,
    queue: VecDeque<ToScan>,
    running: Vec<Running>,
    ready: VecDeque<Probed>,
    /// The row each file has after the probes settled so far: the next probe of the file folds against it.
    rows: BTreeMap<PathBuf, FileRecord>,
    confirm: bool,
    cancelled: Arc<AtomicBool>,
    events: Receiver<Event>,
    wake: Sender<Event>,
}

/// Asks a [`Sweep`] to stop. It is `Clone`, `Send` and `Sync`: a UI cancels from its own thread.
#[derive(Clone, Debug)]
pub struct Canceller {
    cancelled: Arc<AtomicBool>,
    wake: Sender<Event>,
}

impl Canceller {
    /// Asks the sweep to stop and returns at once; a `next` that is blocked returns. Every running probe is then
    /// given up and yielded as [`Unrecorded::Cancelled`] (a probe that had delivered its result first is still
    /// described), then every file not started is, with [`Ended::Unknown`], and then `None`. A cancelled sweep
    /// records nothing about any plugin. Calling it once the sweep has ended or was dropped does nothing.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        // A sweep that is gone has nobody to wake.
        let _ = self.wake.send(Event::Cancel);
    }
}

impl Sweep {
    pub(crate) fn new(prober: &Prober, items: Vec<ToScan>, confirm: bool) -> Sweep {
        let (wake, events) = mpsc::channel();
        Sweep {
            prober: prober.clone(),
            queue: items.into(),
            running: Vec::new(),
            ready: VecDeque::new(),
            rows: BTreeMap::new(),
            confirm,
            cancelled: Arc::new(AtomicBool::new(false)),
            events,
            wake,
        }
    }

    /// A handle that cancels this sweep from another thread.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        Canceller {
            cancelled: Arc::clone(&self.cancelled),
            wake: self.wake.clone(),
        }
    }

    /// Starts every file the lanes allow, in list order.
    fn start_allowed(&mut self) {
        while let Some(lane) = self.queue.front().map(|item| item.lane) {
            let room = match lane {
                Lane::Alone => self.running.is_empty(),
                _ => {
                    self.running.len() < self.prober.parallel.get()
                        && self.running.iter().all(|r| r.attempt.lane != Lane::Alone)
                }
            };
            if !room {
                break;
            }
            let Some(item) = self.queue.pop_front() else {
                break;
            };
            let path = item.file.path.clone();
            match start(&self.prober, item, &self.wake) {
                Ok(running) => self.running.push(running),
                Err(error) => {
                    let attempt = error.attempt.unwrap_or_else(nil);
                    self.ready.push_back(unrecorded(
                        path,
                        attempt,
                        Unrecorded::NotSpawned(error.to_string()),
                        Ended::Unknown,
                    ));
                }
            }
        }
    }

    /// Kills the running children that reached their limit, and gives up on the killed ones the OS has not given
    /// back within `reap`.
    fn enforce_limits(&mut self, now: Instant) {
        let reap = self.prober.limits.reap;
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
                    ended: Ended::KilledAtLimit,
                });
            }
        }
        let (given_up, running): (Vec<_>, Vec<_>) = mem::take(&mut self.running)
            .into_iter()
            .partition(|r| r.killed.is_some_and(|k| limit_reached(k.at, now, reap)));
        self.running = running;
        for running in given_up {
            let ended = running.killed.map_or(Ended::Unknown, |k| k.ended);
            let probed = self.settle(running, ended, Fate::GivenUp);
            self.ready.push_back(probed);
        }
    }

    /// How long until a running child's limit, or the end of the room a killed one has to be given back.
    fn next_deadline(&self, now: Instant) -> Duration {
        let reap = self.prober.limits.reap;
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
    fn settle(&mut self, running: Running, ended: Ended, fate: Fate) -> Probed {
        let Running {
            attempt,
            item,
            child,
            stdin,
            waiter,
            ..
        } = running;
        drop(stdin);
        let reaper = match fate {
            Fate::GivenUp => Some(Reaper::new(child, waiter)),
            Fate::Done => {
                // The waiter's last act was to send the exit: it ends at once.
                let _ = waiter.join();
                None
            }
        };
        let path = item.file.path.clone();
        let pending = match self.prober.dir.claim(&attempt, ended) {
            Ok(claimed) => {
                let previous = self.rows.get(&path).or(item.previous.as_ref());
                match fate {
                    Fate::Done => claimed.pending(previous, &self.prober.policy),
                    // A child the OS has not given back may still write its state: nothing of the attempt is
                    // ours to delete, whether or not its lock happened to be free.
                    Fate::GivenUp => Pending::without_sentinel(
                        claimed.probe.outcome(previous, &self.prober.policy),
                    ),
                }
            }
            Err(error) => Pending::without_sentinel(Outcome {
                path: path.clone(),
                attempt: attempt.id,
                result: Err(Unrecorded::Unreadable(error.to_string())),
            }),
        };
        if let Ok(Record {
            change: Change::Put(row),
            retry_alone,
        }) = &pending.result
        {
            self.rows.insert(path, row.clone());
            if *retry_alone && self.confirm {
                self.queue.push_front(item.alone_after(row.clone()));
            }
        }
        Probed {
            pending,
            ended,
            reaper,
        }
    }

    /// Gives up on `running`: marks each attempt cancelled, kills each child and waits for the OS to give them back,
    /// for at most `reap` in all. Returns each with its fate.
    fn stop(&self, mut running: Vec<Running>) -> Vec<(Running, Fate)> {
        let at = Instant::now();
        for r in &mut running {
            // The marker is the evidence that the parent ended the attempt, and the kill writes none: it comes
            // first. If it cannot be written the child is killed all the same.
            let _ = self.prober.dir.mark_cancelled(r.attempt.id);
            let _ = r.child.kill();
            r.killed = Some(Killed {
                at,
                ended: Ended::Cancelled,
            });
        }
        let reap = self.prober.limits.reap;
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
                        stopped.push((running.remove(i), Fate::Done));
                    }
                }
                Ok(Event::Cancel) => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        stopped.extend(running.into_iter().map(|r| (r, Fate::GivenUp)));
        stopped
    }

    /// The cancel steps: every running probe is given up, every file not started is cancelled.
    fn cancel(&mut self) {
        self.confirm = false;
        let running = mem::take(&mut self.running);
        for (running, fate) in self.stop(running) {
            let probed = self.settle(running, Ended::Cancelled, fate);
            self.ready.push_back(probed);
        }
        for item in mem::take(&mut self.queue) {
            self.ready.push_back(unrecorded(
                item.file.path,
                nil(),
                Unrecorded::Cancelled,
                Ended::Unknown,
            ));
        }
    }

    /// Settles the child whose exit the waiter reported.
    fn exited(&mut self, id: AttemptId, status: &io::Result<ProcessStatus>) {
        // A child that was given up on is not in the list: its reaper has it.
        let Some(i) = self.running.iter().position(|r| r.attempt.id == id) else {
            return;
        };
        let running = self.running.remove(i);
        let ended = running
            .killed
            .map_or_else(|| ended_by(status), |killed| killed.ended);
        let probed = self.settle(running, ended, Fate::Done);
        self.ready.push_back(probed);
    }
}

impl Iterator for Sweep {
    type Item = Probed;

    fn next(&mut self) -> Option<Probed> {
        loop {
            if let Some(probed) = self.ready.pop_front() {
                return Some(probed);
            }
            if self.cancelled.swap(false, Ordering::SeqCst) {
                self.cancel();
                continue;
            }
            self.start_allowed();
            // What has already ended is settled before any limit is judged: a child that exited while the app was
            // away from `next` is a result, not a child past its limit.
            while let Ok(event) = self.events.try_recv() {
                if let Event::Exited(id, status) = event {
                    self.exited(id, &status);
                }
            }
            self.enforce_limits(Instant::now());
            if !self.ready.is_empty() {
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
                    unreachable!("the sweep holds a sender of its own channel")
                }
            }
        }
    }
}

impl FusedIterator for Sweep {}

impl Drop for Sweep {
    fn drop(&mut self) {
        let running = mem::take(&mut self.running);
        for (running, fate) in self.stop(running) {
            // A child the OS gave back has a waiter that ended at once. One it has not is not joined, for a join
            // could block for ever: its waiter is detached and ends by itself when the OS lets the child go.
            if fate == Fate::Done {
                let _ = running.waiter.join();
            }
        }
    }
}

/// What became of a child that was stopped or settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    /// The OS gave it back: its waiter has ended.
    Done,
    /// The OS had not given it back within `reap`: its waiter goes with the [`Reaper`].
    GivenUp,
}

/// The `Ended` a child's exit is: `Unknown` when the wait failed or the status has neither a code nor a signal.
fn ended_by(status: &io::Result<ProcessStatus>) -> Ended {
    status
        .as_ref()
        .ok()
        .and_then(|status| exit_of(*status))
        .map_or(Ended::Unknown, Ended::Exited)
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
fn nil() -> AttemptId {
    AttemptId::from([0; 16])
}

/// A probe that came to nothing, with no sentinel to delete.
fn unrecorded(path: PathBuf, attempt: AttemptId, why: Unrecorded, ended: Ended) -> Probed {
    Probed {
        pending: Pending::without_sentinel(Outcome {
            path,
            attempt,
            result: Err(why),
        }),
        ended,
        reaper: None,
    }
}
