//! What the plugin says, as one stream, and when it has what was given.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_plugin_types::{Error, ErrorKind, Notice, Notify, ParamId, Report, ValueMark};
use tutti_rt_panic::PayloadBin;
use tutti_units::Normalized;

use crate::controller::Controller;

/// The number of the last mark given. One for the process, so that a later activation's are
/// greater.
static LAST_MARK: AtomicU64 = AtomicU64::new(0);

fn next_mark() -> u64 {
    LAST_MARK.fetch_add(1, Ordering::Relaxed) + 1
}

/// How far the processor has to get, and has got, with what was set: shared by the two halves of
/// an activation.
pub(crate) struct ValueProgress {
    /// The mark of the last `set_all`, stored after its values.
    asked: AtomicU64,
    /// A mark up to which the plugin has every value.
    taken: AtomicU64,
    notify: Option<Notify>,
    /// What the app's function panicked with, which the audio thread may not free.
    panics: PayloadBin,
}

impl ValueProgress {
    pub(crate) fn new(notify: Option<Notify>) -> Arc<ValueProgress> {
        Arc::new(ValueProgress {
            asked: AtomicU64::new(0),
            taken: AtomicU64::new(0),
            notify,
            panics: PayloadBin::new(),
        })
    }

    /// The mark asked for by now. A block reads it before it takes any value.
    pub(crate) fn asked(&self) -> u64 {
        // Acquire: the values stored before the mark are seen by what takes them next.
        self.asked.load(Ordering::Acquire)
    }

    /// The plugin has every value given up to `mark`: tells the app. It neither allocates, locks
    /// nor waits, but for what the app's function does.
    pub(crate) fn take_up_to(&self, mark: u64) {
        // Release: what the plugin wrote while it took them is seen before this is.
        self.taken.store(mark, Ordering::Release);
        self.wake();
    }

    fn wake(&self) {
        if let Some(notify) = &self.notify {
            // A panic must not go on into the audio callback.
            if let Err(payload) = tutti_rt_panic::catch(|| notify()) {
                self.panics.put(payload);
            }
        }
    }
}

/// The control side's part of the stream.
pub(crate) struct Reporting {
    pub(crate) progress: Arc<ValueProgress>,
    /// The mark of the last `ValuesTaken` given.
    reported: u64,
    /// The mark of a `read_values` not yet answered.
    asked_read: Option<ValueMark>,
    /// Gathered and not yet given.
    queue: VecDeque<Report>,
}

impl Reporting {
    /// With `queue`, what the app has not read of the activation before.
    pub(crate) fn new(progress: Arc<ValueProgress>, queue: VecDeque<Report>) -> Reporting {
        Reporting {
            progress,
            reported: 0,
            asked_read: None,
            queue,
        }
    }

    /// The mark the plugin has got to and that no [`Report::ValuesTaken`] has said yet.
    fn untold_mark(&self) -> Option<u64> {
        let taken = self.progress.taken.load(Ordering::Acquire);
        (taken > self.reported).then_some(taken)
    }

    /// The whole stream as a deactivation leaves it, which `reading` ends: what was gathered,
    /// then `notices`, then what was due.
    pub(crate) fn into_due(
        mut self,
        notices: Vec<Notice>,
        reading: Option<Report>,
    ) -> VecDeque<Report> {
        let taken = self.untold_mark();
        self.queue.extend(notices.into_iter().map(Report::Notice));
        self.queue
            .extend(taken.map(|mark| Report::ValuesTaken(ValueMark::new(mark))));
        self.queue.extend(reading);
        self.queue
    }

    /// The notices gathered for the stream and not yet given, which are no longer in it.
    pub(crate) fn drain_notices(&mut self) -> Vec<Notice> {
        drain_notices(&mut self.queue)
    }
}

/// Takes the notices out of `queue`.
pub(crate) fn drain_notices(queue: &mut VecDeque<Report>) -> Vec<Notice> {
    let mut notices = Vec::new();
    queue.retain(|report| match report {
        Report::Notice(notice) => {
            notices.push(notice.clone());
            false
        }
        _ => true,
    });
    notices
}

impl Controller {
    /// Sets several values, as [`set`](Self::set) does each, and returns a mark for them.
    ///
    /// None is set if one of them cannot be: for its id, because it is read-only, or because the
    /// plugin declared it badly. A value that a VST 3 plugin refuses is reported as
    /// [`Notice::SetRefused`], and the others are set. A refused value is never heard here; a
    /// plugin in a server can play it for about a block.
    ///
    /// A [`Report::ValuesTaken`] with a mark at least as great follows a block or
    /// [flush](crate::Processor::flush), sent after this call, that the plugin runs and that leaves
    /// no value waiting for it, one set later included. A [`restore`](Self::restore) and a
    /// [preset load](Self::load_preset) drop the values set before them: the report then does not
    /// say that the plugin has those.
    ///
    /// # Errors
    ///
    /// Those of [`set`](Self::set).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::tutti_units::Normalized;
    /// use tutti_plugin_host::{Controller, Error, ParamId};
    ///
    /// # fn example(controller: &mut Controller) -> Result<(), Error> {
    /// let values = [(ParamId::new(0), Normalized::MIN), (ParamId::new(1), Normalized::MAX)];
    /// let given = controller.set_all(&values)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_all(&mut self, values: &[(ParamId, Normalized)]) -> Result<ValueMark, Error> {
        for &(id, _) in values {
            self.check_settable("set_all", id)?;
        }
        let mut is_refused = false;
        for &(id, value) in values {
            match self.set(id, value) {
                Err(error) if error.kind() == ErrorKind::Refused => {
                    self.inner.edits.push(Notice::SetRefused { id });
                    is_refused = true;
                }
                result => result?,
            }
        }
        let mark = next_mark();
        // Release: after the values, so that a block which sees the mark takes them.
        self.inner
            .reporting
            .progress
            .asked
            .store(mark, Ordering::Release);
        // No block need follow to say anything, so the app is told of the refusals here.
        if is_refused {
            self.inner.reporting.progress.wake();
        }
        Ok(ValueMark::new(mark))
    }

    /// Asks for every value the plugin has. The answer is a [`Report::ValuesRead`] with the mark
    /// this returns, from [`try_next_report`](Self::try_next_report), after every change the plugin
    /// reported before the values were read.
    ///
    /// Use it after a [`Notice::ParamsChanged`] that says values changed, such as when a preset is
    /// loaded in the plugin's window. Of several you ask for before you take the answer, you get
    /// one, with the latest mark: wait for a mark of yours or greater.
    ///
    /// # Errors
    ///
    /// None in your own process. A plugin in a server can fail this call, so that code for both
    /// handles it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Controller, Error, Report};
    ///
    /// # fn example(controller: &mut Controller) -> Result<(), Error> {
    /// let asked = controller.read_values()?;
    /// while let Some(report) = controller.try_next_report() {
    ///     if let Report::ValuesRead { at, values } = report {
    ///         assert!(at >= asked);
    ///         println!("{:?}", values?);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn read_values(&mut self) -> Result<ValueMark, Error> {
        let mark = ValueMark::new(next_mark());
        // An answer not yet given is replaced by the one to come, which has the greater mark.
        self.inner
            .reporting
            .queue
            .retain(|report| !matches!(report, Report::ValuesRead { .. }));
        self.inner.reporting.asked_read = Some(mark);
        // As a server does when an answer arrives.
        self.inner.reporting.progress.wake();
        Ok(mark)
    }

    /// Returns the next thing the plugin says, or `None` if there is nothing now. It never waits.
    ///
    /// It gives what [`take_notices`](Self::take_notices) gives, each as a [`Report::Notice`], and
    /// with them the answers to [`read_values`](Self::read_values) and the
    /// [`Report::ValuesTaken`]s of [`set_all`](Self::set_all), in order. A notice that one of the
    /// two methods returns, the other does not.
    ///
    /// Call it until it returns `None`, on the main thread, where you would take the notices: when
    /// the host's [`with_notify`](crate::Host::with_notify) function runs, after blocks and after
    /// other calls into the plugin.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Controller, EditKind, Notice, Report};
    ///
    /// fn read(controller: &mut Controller) {
    ///     while let Some(report) = controller.try_next_report() {
    ///         if let Report::Notice(Notice::Edit { id, kind: EditKind::Value(value) }) = report {
    ///             println!("the user set {id:?} to {value:?}");
    ///         }
    ///     }
    /// }
    /// ```
    pub fn try_next_report(&mut self) -> Option<Report> {
        self.inner.reporting.progress.panics.clear();
        if let Some(report) = self.inner.reporting.queue.pop_front() {
            return Some(report);
        }
        // Read before the notices: what the plugin said while it took the values comes first.
        let taken = self.inner.reporting.untold_mark();
        let notices = self.take_notices();
        self.inner
            .reporting
            .queue
            .extend(notices.into_iter().map(Report::Notice));
        if let Some(taken) = taken {
            self.inner.reporting.reported = taken;
            let report = Report::ValuesTaken(ValueMark::new(taken));
            self.inner.reporting.queue.push_back(report);
        }
        if let Some(at) = self.inner.reporting.asked_read.take() {
            let report = self.reading(at);
            self.inner.reporting.queue.push_back(report);
        }
        self.inner.reporting.queue.pop_front()
    }

    /// The answer to the reading of the mark `at`, with what the plugin has now.
    fn reading(&mut self, at: ValueMark) -> Report {
        let values = self
            .inner
            .sender
            .ids()
            .into_iter()
            .filter_map(|id| Some((id, self.value(id).ok()?)))
            .collect();
        Report::ValuesRead {
            at,
            values: Ok(values),
        }
    }

    /// The answer to a reading asked for and not yet given. It stays asked for, as the
    /// deactivation that wants it may fail.
    pub(crate) fn unanswered_reading(&mut self) -> Option<Report> {
        let at = self.inner.reporting.asked_read?;
        Some(self.reading(at))
    }
}
