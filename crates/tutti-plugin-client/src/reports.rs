//! What a server says of a plugin, as one stream.

use std::collections::VecDeque;
use std::fmt;
use std::mem;
use std::pin::Pin;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use futures_core::Stream;
use tutti_plugin_types::{EditKind, Error, Notice, Notices, ParamId};
use tutti_rt_notify::Notifier;
use tutti_units::{Losses, Normalized, Samples, Tail};

/// A place in the order of what you give a plugin and what it says.
///
/// [`Controller::set_all`](crate::Controller::set_all),
/// [`ValueSetter::set_all`](crate::ValueSetter::set_all) and
/// [`Controller::read_values`](crate::Controller::read_values) return one, and a later one is
/// greater.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_client::{ValueMark, Report, Reports};
///
/// /// Returns whether the plugin has what was given at `given`.
/// fn has_arrived(reports: &mut Reports, given: ValueMark) -> bool {
///     std::iter::from_fn(|| reports.try_next())
///         .any(|report| matches!(report, Report::ValuesTaken(mark) if mark >= given))
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueMark(pub(crate) u64);

/// One thing a server says of a plugin.
///
/// See [`Reports`].
///
/// Two readings that failed are equal if they failed with the same [kind](Error::kind) and message.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Report {
    /// What the plugin reports.
    Notice(Notice),
    /// The answer to [`Controller::read_values`](crate::Controller::read_values).
    ///
    /// Of several you have not taken, a reading with values replaces all before it. One that failed
    /// replaces only others that failed. So a reading you asked for may be reported as a later one:
    /// wait for `at >= asked`, not for `at == asked`.
    ///
    /// None comes after [`Ended`](Self::Ended), nor after the plugin was dropped or closed.
    ValuesRead {
        /// What `read_values` returned for this reading.
        at: ValueMark,
        /// Each parameter that could be read and its value, with those still on their way to the
        /// plugin in their place. Or why the values were not read, which is [`ErrorKind::Gone`] if
        /// the server ended first.
        ///
        /// [`ErrorKind::Gone`]: crate::ErrorKind::Gone
        values: Result<Vec<(ParamId, Normalized)>, Error>,
    },
    /// The plugin has every value given up to this mark, but those a restore asked for since has
    /// dropped. What it reported before it had them came before this.
    ValuesTaken(ValueMark),
    /// So many reports did not fit and were dropped. Only gestures, groups of edits and requests to
    /// clear a parameter are ever dropped: take a gesture you saw begin as ended, and read the
    /// values again.
    Lost(Losses),
    /// The server ended. Nothing follows.
    Ended(Exit),
}

impl PartialEq for Report {
    fn eq(&self, other: &Report) -> bool {
        match (self, other) {
            (Report::Notice(a), Report::Notice(b)) => a == b,
            (
                Report::ValuesRead { at, values },
                Report::ValuesRead {
                    at: other_at,
                    values: other_values,
                },
            ) => {
                let is_same = match (values, other_values) {
                    (Ok(a), Ok(b)) => a == b,
                    (Err(a), Err(b)) => a.kind() == b.kind() && a.reason() == b.reason(),
                    _ => false,
                };
                at == other_at && is_same
            }
            (Report::ValuesTaken(a), Report::ValuesTaken(b)) => a == b,
            (Report::Lost(a), Report::Lost(b)) => a == b,
            (Report::Ended(a), Report::Ended(b)) => a == b,
            // Each variant by name, so that a new one does not compile until it equals itself.
            (
                Report::Notice(_)
                | Report::ValuesRead { .. }
                | Report::ValuesTaken(_)
                | Report::Lost(_)
                | Report::Ended(_),
                _,
            ) => false,
        }
    }
}

/// How a server ended.
///
/// See [`Server::ended`](crate::Server::ended).
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_client::{Exit, ExitCause};
///
/// fn report(exit: Exit) {
///     match exit.cause() {
///         ExitCause::TimedOut => println!("a plugin hung"),
///         ExitCause::Killed => println!("you killed the server"),
///         _ => println!("the server ended: {:?}", exit.status()),
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    pub(crate) status: Option<ExitStatus>,
    pub(crate) cause: ExitCause,
}

impl Exit {
    /// Returns the status of the process, or `None` if the system did not give one.
    ///
    /// See [`Exit`]'s [examples](Exit#examples).
    #[must_use]
    pub fn status(&self) -> Option<ExitStatus> {
        self.status
    }

    /// Returns why the process ended.
    ///
    /// See [`Exit`]'s [examples](Exit#examples).
    #[must_use]
    pub fn cause(&self) -> ExitCause {
        self.cause
    }
}

/// Why a server ended.
///
/// See [`Exit`]'s [examples](Exit#examples).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExitCause {
    /// It ended by itself, as when a plugin crashes it.
    Exited,
    /// You killed it.
    Killed,
    /// It was killed for passing one of its [`Timeouts`](crate::Timeouts).
    TimedOut,
}

/// The number of the last mark given. One for the process, so that no two are the same.
static LAST_MARK: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_mark() -> u64 {
    LAST_MARK.fetch_add(1, Ordering::Relaxed) + 1
}

/// The most gesture and group markers kept.
const MAX_MARKER_REPORTS: usize = 4096;

/// The reports not yet taken, and who waits for one.
#[derive(Debug, Default)]
pub(crate) struct ReportQueue {
    queued: Mutex<QueuedReports>,
    /// The tail, as [`encode_tail`] writes it.
    encoded_tail: AtomicU64,
}

#[derive(Default)]
struct QueuedReports {
    /// Each with its number, which only grows.
    reports: VecDeque<(u64, Report)>,
    last_number: u64,
    waker: Option<Waker>,
    notifier: Option<Notifier>,
    marker_count: usize,
    param_clear_count: usize,
    is_closed: bool,
    /// Every report dropped since the plugin was loaded.
    total_losses: Losses,
}

impl fmt::Debug for QueuedReports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Items")
            .field("reports", &self.reports)
            .field("is_closed", &self.is_closed)
            .finish_non_exhaustive()
    }
}

fn is_marker_notice(notice: &Notice) -> bool {
    matches!(
        notice,
        Notice::EditGroupBegin
            | Notice::EditGroupEnd
            | Notice::Edit {
                kind: EditKind::Begin | EditKind::End,
                ..
            }
    )
}

impl QueuedReports {
    fn append(&mut self, report: Report) {
        self.last_number += 1;
        self.reports.push_back((self.last_number, report));
    }

    /// A loss is told after everything it may have cut. At most two [`Report::Lost`] wait: one with
    /// reports behind it stays where it is, so that losses that do not stop cannot keep it from the
    /// reader, and the later ones are counted in a second, which moves to the end as it grows.
    fn add_loss_report(&mut self, mut losses: Losses) {
        self.total_losses += losses;
        let is_lost = |(_, report): &(u64, Report)| matches!(report, Report::Lost(_));
        let first = self.reports.iter().position(is_lost);
        let last = self.reports.iter().rposition(is_lost);
        let is_at_end = last.is_some_and(|at| at + 1 == self.reports.len());
        if let Some(at) = last.filter(|_| first != last || is_at_end)
            && let Some((_, Report::Lost(before))) = self.remove(at)
        {
            losses += before;
        }
        self.append(Report::Lost(losses));
    }

    /// Takes the report at `at` out. Marks it leaves side by side are one, the later: nothing is
    /// between them any more.
    fn remove(&mut self, at: usize) -> Option<(u64, Report)> {
        let removed = self.reports.remove(at);
        let is_values_taken_report =
            |at: usize| matches!(self.reports.get(at), Some((_, Report::ValuesTaken(_))));
        if at > 0 && is_values_taken_report(at - 1) && is_values_taken_report(at) {
            self.reports.remove(at - 1);
        }
        removed
    }

    fn push(&mut self, report: Report) {
        match report {
            Report::Notice(notice) => self.push_notice(notice),
            // Adjacent ones say the same as the later.
            Report::ValuesTaken(mark) => match self.reports.back_mut() {
                Some((_, Report::ValuesTaken(last))) => *last = mark.max(*last),
                _ => self.append(Report::ValuesTaken(mark)),
            },
            Report::ValuesRead { ref values, .. } => {
                // A failure keeps the last values that were read.
                let is_failure = values.is_err();
                let is_replaced = |(_, old): &(u64, Report)| match old {
                    Report::ValuesRead { values, .. } => !is_failure || values.is_err(),
                    _ => false,
                };
                // Twice at most: values may have a failure behind them.
                while let Some(at) = self.reports.iter().rposition(is_replaced) {
                    self.remove(at);
                }
                self.append(report);
            }
            Report::Lost(lost) => self.add_loss_report(lost),
            Report::Ended(_) => self.append(report),
        }
    }

    fn push_notice(&mut self, notice: Notice) {
        if is_marker_notice(&notice) {
            if self.marker_count == MAX_MARKER_REPORTS {
                self.add_loss_report(Losses::lost(1));
            } else {
                self.marker_count += 1;
                self.append(Report::Notice(notice));
            }
            return;
        }
        if let Notice::Edit { id, .. } = notice {
            self.push_edit(id, notice);
            return;
        }
        let same = self.reports.iter().rposition(|(_, report)| {
            let Report::Notice(old) = report else {
                return false;
            };
            match (old, &notice) {
                (Notice::SetRefused { id }, Notice::SetRefused { id: other })
                | (
                    Notice::ParamClearRequested { id, .. },
                    Notice::ParamClearRequested { id: other, .. },
                ) => id == other,
                (old, new) => mem::discriminant(old) == mem::discriminant(new),
            }
        });
        let old = same.and_then(|at| self.remove(at));
        if old.is_none() && matches!(notice, Notice::ParamClearRequested { .. }) {
            if self.param_clear_count == Notices::MAX_PARAM_CLEARS {
                self.add_loss_report(Losses::lost(1));
                return;
            }
            self.param_clear_count += 1;
        }
        // Merged by the rule of a take of notices.
        let mut merged = Notices::default();
        if let Some((_, Report::Notice(old))) = old {
            merged.push(old);
        }
        merged.push(notice);
        for notice in merged {
            self.append(Report::Notice(notice));
        }
    }

    /// A value the user set replaces the one of the same parameter before it, within one gesture
    /// and one group.
    fn push_edit(&mut self, id: ParamId, notice: Notice) {
        for at in (0..self.reports.len()).rev() {
            let Report::Notice(old) = &self.reports[at].1 else {
                continue;
            };
            match old {
                Notice::EditGroupBegin | Notice::EditGroupEnd => break,
                Notice::Edit { id: of, kind } if *of == id => {
                    if matches!(kind, EditKind::Value(_)) {
                        self.remove(at);
                    }
                    break;
                }
                _ => {}
            }
        }
        self.append(Report::Notice(notice));
    }

    fn pop_report(&mut self) -> Option<Report> {
        let (_, report) = self.reports.pop_front()?;
        if let Report::Notice(notice) = &report {
            if is_marker_notice(notice) {
                self.marker_count -= 1;
            } else if matches!(notice, Notice::ParamClearRequested { .. }) {
                self.param_clear_count -= 1;
            }
        }
        Some(report)
    }
}

impl ReportQueue {
    fn lock_queued(&self) -> MutexGuard<'_, QueuedReports> {
        self.queued.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes whoever waits, after `change`. Nothing of theirs runs under the lock.
    fn update_and_wake(&self, change: impl FnOnce(&mut QueuedReports)) {
        let (waker, notifier) = {
            let mut queued_reports = self.lock_queued();
            if queued_reports.is_closed {
                return;
            }
            change(&mut queued_reports);
            (queued_reports.waker.take(), queued_reports.notifier.clone())
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        if let Some(notifier) = notifier {
            notifier.notify();
        }
    }

    pub(crate) fn push(&self, report: Report) {
        self.update_and_wake(|queued_reports| queued_reports.push(report));
    }

    /// No more will come.
    pub(crate) fn close(&self) {
        self.update_and_wake(|queued_reports| queued_reports.is_closed = true);
    }

    /// The number of the last report so far.
    pub(crate) fn last_report_number(&self) -> u64 {
        self.lock_queued().last_number
    }

    /// The edits not yet taken, each with its number.
    pub(crate) fn queued_edits(&self) -> Vec<(u64, Notice)> {
        let queued_reports = self.lock_queued();
        let edits = queued_reports
            .reports
            .iter()
            .filter_map(|(number, report)| match report {
                Report::Notice(notice @ Notice::Edit { .. }) => Some((*number, notice.clone())),
                _ => None,
            });
        edits.collect()
    }

    /// Changes or drops each notice not yet taken that came by `position`, as `change` says.
    pub(crate) fn rewrite_notices_until(
        &self,
        position: u64,
        change: impl Fn(&Notice) -> Option<Notice>,
    ) {
        let mut queued_reports = self.lock_queued();
        let reports = mem::take(&mut queued_reports.reports);
        queued_reports.reports = reports
            .into_iter()
            .filter_map(|(number, report)| match report {
                Report::Notice(notice) if number <= position => {
                    change(&notice).map(|notice| (number, Report::Notice(notice)))
                }
                other => Some((number, other)),
            })
            .collect();
    }

    pub(crate) fn losses(&self) -> Losses {
        self.lock_queued().total_losses
    }

    pub(crate) fn set_tail(&self, tail: Tail) {
        self.encoded_tail
            .store(encode_tail(tail), Ordering::Release);
    }

    pub(crate) fn tail(&self) -> Tail {
        decode_tail(self.encoded_tail.load(Ordering::Acquire))
    }
}

/// A tail as one number: the three without a length are the three greatest, and 0 is unknown.
fn encode_tail(tail: Tail) -> u64 {
    match tail {
        Tail::Unbounded => u64::MAX,
        Tail::None => u64::MAX - 1,
        Tail::Finite(frames) => {
            u64::try_from(frames.get())
                .unwrap_or(u64::MAX)
                .min(u64::MAX - 3)
                + 1
        }
        _ => 0,
    }
}

fn decode_tail(encoded: u64) -> Tail {
    const ENCODED_NO_TAIL: u64 = u64::MAX - 1;
    match encoded {
        0 => Tail::Unknown,
        u64::MAX => Tail::Unbounded,
        ENCODED_NO_TAIL => Tail::None,
        frames => Tail::Finite(Samples::new(
            usize::try_from(frames - 1).unwrap_or(usize::MAX),
        )),
    }
}

/// What the server says of one plugin, in the order it happened.
///
/// You get one with each plugin, from [`Server::load`](crate::Server::load), and it follows the
/// plugin through its activations. It is a [`Stream`]; without an executor, read it with
/// [`try_next`](Self::try_next). It ends after [`Report::Ended`], or when the plugin is closed. It
/// does not keep the server running.
///
/// Reports that say the same are merged while you have not taken them, so the stream stays small
/// however seldom you read it. A value your user set is replaced by a later one of the same
/// parameter, so the last value of each parameter is never lost. [`Report::Ended`],
/// [`Report::ValuesRead`], [`Report::ValuesTaken`] and every notice of the plugin's except
/// gestures, groups and requests to clear are never dropped.
///
/// A value of before a gesture or a group is kept beside one from within it, so unread the stream
/// can hold one value of each parameter for each such stretch: fewer than 4096 stretches, times the
/// number of parameters.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_client::{EditKind, Notice, Report, Reports};
///
/// fn read(reports: &mut Reports) {
///     while let Some(report) = reports.try_next() {
///         match report {
///             Report::Notice(Notice::Edit { id, kind: EditKind::Value(value) }) => {
///                 println!("the user set {id:?} to {value:?}");
///             }
///             Report::Ended(exit) => println!("the server ended: {exit:?}"),
///             _ => {}
///         }
///     }
/// }
/// ```
#[derive(Debug)]
pub struct Reports {
    queue: Arc<ReportQueue>,
}

impl Reports {
    pub(crate) fn new(queue: Arc<ReportQueue>) -> Reports {
        Reports { queue }
    }

    /// Returns the next report, or `None` if there is none now. It never waits.
    ///
    /// See [`Reports`]'s [examples](Reports#examples).
    pub fn try_next(&mut self) -> Option<Report> {
        self.queue.lock_queued().pop_report()
    }

    /// Returns whether no more reports will come. Those that came before can still be read.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(reports: &mut tutti_plugin_client::Reports) {
    /// while let Some(report) = reports.try_next() {
    ///     println!("{report:?}");
    /// }
    /// let is_over = reports.is_closed();
    /// # }
    /// ```
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.queue.lock_queued().is_closed
    }

    /// Wakes `notifier` whenever a report comes, for a consumer that waits on its listener in place
    /// of polling the stream. One that came before wakes it at once.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_rt_notify::Notifiers;
    ///
    /// # async fn example(mut reports: tutti_plugin_client::Reports) {
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, mut listener) = notifiers.notifier();
    /// reports.set_notifier(notifier);
    /// loop {
    ///     while let Some(report) = reports.try_next() {
    ///         println!("{report:?}");
    ///     }
    ///     listener.notified().await;
    /// }
    /// # }
    /// ```
    pub fn set_notifier(&mut self, notifier: Notifier) {
        let mut queued_reports = self.queue.lock_queued();
        if !queued_reports.reports.is_empty() || queued_reports.is_closed {
            notifier.notify();
        }
        queued_reports.notifier = Some(notifier);
    }
}

impl Stream for Reports {
    type Item = Report;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Report>> {
        let mut queued_reports = self.queue.lock_queued();
        match queued_reports.pop_report() {
            Some(report) => Poll::Ready(Some(report)),
            None if queued_reports.is_closed => Poll::Ready(None),
            None => {
                queued_reports.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

#[cfg(test)]
mod tests;
