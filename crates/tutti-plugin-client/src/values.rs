//! The values set for an active plugin, from [`Controller::set`](crate::Controller::set) to the
//! processor that puts them into its requests: the in-process host's carrier, a slot per parameter
//! with the latest value, and the generation up to which the server said the plugin has taken
//! everything.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard};

use tutti_param::ParamId;
use tutti_plugin_types::{Error, ErrorKind};
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::{
    Epoch, Generation, SeqSlotsReader, SeqSlotsWriter, WriteGuard, WriteGuards, seq_slots,
};
use tutti_units::Normalized;

use crate::reports::next_mark;

/// What the main side, and the thread that completes a restore, share.
pub(crate) struct Values {
    set: Mutex<Set>,
    /// A guard for each restore the server has not answered. While there is one, no value is sent:
    /// one set after a restore was asked for must reach the plugin after the state.
    restoring: WriteGuards,
    /// The mark of the last values written.
    mark: AtomicU64,
}

/// In the carrier, a value of the plugin's own: the server's processor has it from the server, so
/// no request carries it. No `Normalized` has these bits.
const PLUGINS: u64 = u64::MAX;

/// What `set` answers for a parameter whatever the value, if it refuses it.
type Refusal = Option<(ErrorKind, String)>;

pub(crate) struct Set {
    /// In id order, which is slot order, each with what `set` answers for it whatever the value.
    params: Box<[(ParamId, Refusal)]>,
    /// The last value set in each slot, with the carrier's generation that includes it.
    values: Box<[Option<(Normalized, Generation)>]>,
    /// How often each slot's value was replaced by one of the plugin's: a value taken before is
    /// stale.
    replacements: Box<[u64]>,
    carrier: SeqSlotsWriter<u64>,
    applied: Gauge<Generation>,
    /// For each restore the server has not answered, oldest first, the values that stand again if
    /// it fails, and its guard.
    restores: VecDeque<(Vec<(ParamId, Normalized)>, WriteGuard)>,
}

/// The two ends of an activation's values. `refusals` is what the server listed.
pub(crate) fn channel(mut refusals: Vec<(ParamId, Option<Error>)>) -> (Arc<Values>, Waiting) {
    refusals.sort_by_key(|(id, _)| *id);
    refusals.dedup_by_key(|(id, _)| *id);
    let ids: Box<[ParamId]> = refusals.iter().map(|(id, _)| *id).collect();
    let params: Box<[_]> = refusals
        .into_iter()
        .map(|(id, refused)| {
            let refused = refused.map(|error| (error.kind(), error.reason().to_owned()));
            (id, refused)
        })
        .collect();
    let slots = ids.len();
    let (carrier, reader) = seq_slots::<u64>(slots);
    let (applied_writer, applied) = gauge(carrier.written());
    let epoch = reader.epoch();
    let values = Arc::new(Values {
        set: Mutex::new(Set {
            params,
            values: vec![None; slots].into_boxed_slice(),
            replacements: vec![0; slots].into_boxed_slice(),
            carrier,
            applied,
            restores: VecDeque::new(),
        }),
        restoring: WriteGuards::default(),
        mark: AtomicU64::new(0),
    });
    let waiting = Waiting {
        values: Arc::clone(&values),
        ids,
        carrier: reader,
        applied: applied_writer,
        waiting: vec![None; slots].into_boxed_slice(),
        order: Vec::with_capacity(slots),
        epoch,
        restoring: false,
        given: 0,
        sent_mark: 0,
    };
    (values, waiting)
}

impl Values {
    /// The main side. The audio thread never takes this lock.
    pub(crate) fn set(&self) -> MutexGuard<'_, Set> {
        self.set.lock()
    }

    /// A restore is asked for: every value set so far is dropped, and none is sent until the
    /// [`AfterRestore`] of its answer is dropped.
    /// Writes each of `values`, or none if one cannot be set, and returns their mark.
    pub(crate) fn store_all(&self, values: &[(ParamId, Normalized)]) -> Result<u64, Error> {
        let mut set = self.set();
        for &(id, _) in values {
            set.settable(id)?;
        }
        for &(id, value) in values {
            set.store(id, value)?;
        }
        // Under the lock, so that the marks are in the order of the writes.
        Ok(self.mark_written())
    }

    /// The mark of what has been written by now.
    pub(crate) fn mark_written(&self) -> u64 {
        let mark = next_mark();
        self.mark.fetch_max(mark, Ordering::Release);
        mark
    }

    pub(crate) fn begin_restore(&self) {
        // Before the writes it keeps back: a value set from here on is sent by no sweep that finds no guard.
        let guard = self.restoring.begin();
        let mut set = self.set();
        let before = set.pending();
        set.carrier.new_epoch();
        set.values.fill(None);
        set.restores.push_back((before, guard));
    }
}

impl Set {
    /// Records `value` for `id`, or says why not, as the in-process host's `set` does.
    pub(crate) fn store(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        let slot = self.settable(id)?;
        self.write(slot, value);
        Ok(())
    }

    /// The slot of `id`, or why it takes no value.
    fn settable(&self, id: ParamId) -> Result<usize, Error> {
        let slot = self
            .params
            .binary_search_by_key(&id, |(id, _)| *id)
            .map_err(|_| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("set: the plugin has no parameter {}", id.get()),
                )
            })?;
        match &self.params[slot].1 {
            Some((kind, reason)) => Err(Error::new(*kind, reason.clone())),
            None => Ok(slot),
        }
    }

    /// Records a value the plugin's side gave a VST 3 parameter, an edit of its user's: it is
    /// pending, in place of an earlier one, until an answer to a later request says the plugin has
    /// taken everything. An earlier one that no request has carried yet is not sent.
    pub(crate) fn edited(&mut self, id: ParamId, value: Normalized) {
        if let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) {
            self.carrier.write(slot, PLUGINS);
            self.values[slot] = Some((value, self.carrier.written()));
            self.replacements[slot] += 1;
        }
    }

    /// Drops every value set that the plugin has not taken: a CLAP plugin reported new values,
    /// which take effect at once (`params.h`), or an Audio Unit did, which has them already. While
    /// a restore is unanswered nothing is dropped: what was set since it was asked for comes after
    /// the state. Returns whether the values were dropped.
    pub(crate) fn replaced(&mut self) -> bool {
        if !self.restores.is_empty() {
            return false;
        }
        for slot in 0..self.values.len() {
            self.drop_unsent(slot);
        }
        true
    }

    /// Drops the value set for `id` that the plugin has not taken: an Audio Unit's own edit, which
    /// it has already. As with [`replaced`](Self::replaced), nothing is dropped while a restore is
    /// unanswered.
    pub(crate) fn replaced_one(&mut self, id: ParamId) {
        if !self.restores.is_empty() {
            return;
        }
        if let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) {
            self.drop_unsent(slot);
        }
    }

    fn drop_unsent(&mut self, slot: usize) {
        self.replacements[slot] += 1;
        if self.values[slot].take().is_some() {
            self.carrier.write(slot, PLUGINS);
        }
    }

    fn write(&mut self, slot: usize, value: Normalized) {
        self.carrier.write(slot, value.get().to_bits());
        self.values[slot] = Some((value, self.carrier.written()));
    }

    fn pending_in(&self, slot: usize) -> Option<Normalized> {
        let (value, at) = self.values[slot]?;
        (!self.applied.get().has_reached(at)).then_some(value)
    }

    /// Every parameter with what `set` answers for it whatever the value, in id order.
    pub(crate) fn writable(&self) -> Vec<(ParamId, Result<(), Error>)> {
        self.params
            .iter()
            .map(|(id, _)| (*id, self.settable(*id).map(drop)))
            .collect()
    }

    /// The value set for `id` that the plugin is not known to have taken.
    pub(crate) fn pending_of(&self, id: ParamId) -> Option<Normalized> {
        let slot = self.params.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        self.pending_in(slot)
    }

    /// The pending values, each with how often its parameter's value has been replaced by the
    /// plugin's: give both to [`is_replaced_since`](Self::is_replaced_since).
    pub(crate) fn pending_marked(&self) -> Vec<(ParamId, Normalized, u64)> {
        (0..self.params.len())
            .filter_map(|slot| {
                let value = self.pending_in(slot)?;
                Some((self.params[slot].0, value, self.replacements[slot]))
            })
            .collect()
    }

    /// Whether the plugin has replaced the value of `id` since it had been replaced `times`.
    pub(crate) fn is_replaced_since(&self, id: ParamId, times: u64) -> bool {
        self.params
            .binary_search_by_key(&id, |(id, _)| *id)
            .is_ok_and(|slot| self.replacements[slot] != times)
    }

    /// Every value the plugin is not known to have taken, in id order.
    pub(crate) fn pending(&self) -> Vec<(ParamId, Normalized)> {
        (0..self.params.len())
            .filter_map(|slot| Some((self.params[slot].0, self.pending_in(slot)?)))
            .collect()
    }

    /// The server answered the oldest unanswered restore: with `Some`, the plugin has the state,
    /// and these are the values to set on top of it; with `None` it failed, and the values from
    /// before it stand again. A value set or edited since the restore was asked for is newer, and
    /// stays.
    pub(crate) fn answer_restore(
        &mut self,
        restored: Option<Vec<(ParamId, Normalized)>>,
    ) -> AfterRestore {
        let (before, restoring) = match self.restores.pop_front() {
            Some((before, guard)) => (before, Some(guard)),
            None => (Vec::new(), None),
        };
        let mut after = AfterRestore {
            restoring,
            ..AfterRestore::default()
        };
        for (id, value) in restored.unwrap_or(before) {
            match self.settable(id) {
                Err(error) => after.refused.push((id, error)),
                // A later restore is on its way and replaces the value, unless it fails.
                Ok(_) if let Some((next, _)) = self.restores.front_mut() => {
                    if next.iter().all(|(other, _)| *other != id) {
                        next.push((id, value));
                    }
                }
                Ok(slot) if self.values[slot].is_none() => {
                    self.write(slot, value);
                    after.set.push((id, value));
                }
                Ok(_) => {}
            }
        }
        after
    }
}

/// What the answer to a restore did with the values that came with it.
#[derive(Debug, Default)]
pub(crate) struct AfterRestore {
    /// Those now set.
    pub(crate) set: Vec<(ParamId, Normalized)>,
    /// Those the plugin takes no value for, each with why.
    pub(crate) refused: Vec<(ParamId, Error)>,
    /// The answered restore's guard: no value is sent until it is dropped, so what the plugin's
    /// side is to be told of them is told first.
    pub(crate) restoring: Option<WriteGuard>,
}

/// The processor's side: the values no request has carried yet. Nothing here allocates, frees,
/// locks or waits.
pub(crate) struct Waiting {
    values: Arc<Values>,
    ids: Box<[ParamId]>,
    carrier: SeqSlotsReader<u64>,
    applied: GaugeWriter<Generation>,
    waiting: Box<[Option<Normalized>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than
    /// `waiting`, which is the room it was allocated with.
    order: Vec<usize>,
    epoch: Epoch,
    /// A restore was unanswered at the last [`sweep`](Self::sweep): what waits is kept, not sent.
    restoring: bool,
    /// The mark read before the last sweep: what was written up to it has been swept.
    given: u64,
    /// The mark of the values sent so far.
    sent_mark: u64,
}

impl Waiting {
    fn enter(&mut self, epoch: Epoch) {
        if epoch != self.epoch {
            for slot in self.order.drain(..) {
                self.waiting[slot] = None;
            }
            self.epoch = epoch;
        }
    }

    /// Takes what was set since the last request, to send unless a restore is waiting for its
    /// answer.
    pub(crate) fn sweep(&mut self) {
        let Waiting {
            values,
            carrier,
            waiting,
            order,
            epoch,
            restoring,
            given,
            ..
        } = self;
        *given = values.mark.load(Ordering::Acquire);
        *restoring = carrier.drain_guarded(&values.restoring, |slot, bits, of| {
            if of != *epoch {
                for slot in order.drain(..) {
                    waiting[slot] = None;
                }
                *epoch = of;
            }
            if bits == PLUGINS {
                if waiting[slot].take().is_some() {
                    order.retain(|&other| other != slot);
                }
                return;
            }
            // The writer stores what a `Normalized` holds, so nothing is changed here.
            let value = Normalized::clamped(f64::from_bits(bits));
            if waiting[slot].replace(value).is_none() && order.len() < waiting.len() {
                order.push(slot);
            }
        });
        // With nothing written since the epoch ended, the drain yields nothing that says so.
        let now = self.carrier.epoch();
        self.enter(now);
    }

    /// The parameters, in order.
    pub(crate) fn ids(&self) -> impl Iterator<Item = ParamId> + '_ {
        self.ids.iter().copied()
    }

    /// The restores asked for before the values that wait were set.
    pub(crate) fn restores(&self) -> u32 {
        self.epoch.get()
    }

    /// Whether a value waits for a request.
    pub(crate) fn any_waiting(&self) -> bool {
        !self.order.is_empty()
    }

    /// How many values the next request carries, `most` at most; none while a restore waits.
    pub(crate) fn sendable(&self, most: usize) -> usize {
        if self.restoring {
            0
        } else {
            self.order.len().min(most)
        }
    }

    /// The first `count` values that wait.
    pub(crate) fn first(&self, count: usize) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.order
            .iter()
            .take(count)
            .filter_map(|&slot| Some((self.ids[slot], self.waiting[slot]?)))
    }

    /// A request carried the first `count`. With nothing left, answers how far the carrier is in
    /// the requests sent: what is [applied](Self::applied) once the server says the plugin has
    /// taken everything.
    /// The mark of a request with `count` values: it says all given so far only when the request
    /// carries all that waits.
    pub(crate) fn mark_with(&self, count: usize) -> u64 {
        match !self.restoring && count >= self.order.len() {
            true => self.given,
            false => self.sent_mark,
        }
    }

    pub(crate) fn sent(&mut self, count: usize) -> Option<Generation> {
        self.sent_mark = self.mark_with(count);
        let count = count.min(self.order.len());
        for slot in self.order.drain(..count) {
            self.waiting[slot] = None;
        }
        self.order.is_empty().then(|| self.carrier.swept())
    }

    pub(crate) fn applied(&mut self, up_to: Generation) {
        self.applied.set(up_to);
    }
}

#[cfg(test)]
mod tests;
