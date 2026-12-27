//! The values set for an active plugin, from [`Controller::set`](crate::Controller::set) to the
//! processor that puts them into its requests: the in-process host's slots, one per parameter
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
pub(crate) struct SharedValues {
    table: Mutex<ValueTable>,
    /// A guard for each restore the server has not answered. While there is one, no value is sent:
    /// one set after a restore was asked for must reach the plugin after the state.
    restore_guards: WriteGuards,
    /// The mark of the last values written.
    last_written_mark: AtomicU64,
}

/// In a slot, a value of the plugin's own: the server's processor has it from the server, so
/// no request carries it. No `Normalized` has these bits.
const PLUGIN_OWNED_BITS: u64 = u64::MAX;

/// What `set` answers for a parameter whatever the value, if it refuses it.
type Refusal = Option<(ErrorKind, String)>;

pub(crate) struct ValueTable {
    /// In id order, which is slot order, each with what `set` answers for it whatever the value.
    params: Box<[(ParamId, Refusal)]>,
    /// The last value set in each slot, with the slots' generation that includes it.
    values: Box<[Option<(Normalized, Generation)>]>,
    /// How often each slot's value was replaced by one of the plugin's: a value taken before is
    /// stale.
    replacement_counts: Box<[u64]>,
    value_slots: SeqSlotsWriter<u64>,
    applied: Gauge<Generation>,
    /// For each restore the server has not answered, oldest first, the values that stand again if
    /// it fails, and its guard.
    pending_restores: VecDeque<(Vec<(ParamId, Normalized)>, WriteGuard)>,
}

/// The two ends of an activation's values. `refusals` is what the server listed.
pub(crate) fn channel(
    mut refusals: Vec<(ParamId, Option<Error>)>,
) -> (Arc<SharedValues>, UnsentValues) {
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
    let (value_slots, reader) = seq_slots::<u64>(slots);
    let (applied_writer, applied) = gauge(value_slots.written());
    let epoch = reader.epoch();
    let values = Arc::new(SharedValues {
        table: Mutex::new(ValueTable {
            params,
            values: vec![None; slots].into_boxed_slice(),
            replacement_counts: vec![0; slots].into_boxed_slice(),
            value_slots,
            applied,
            pending_restores: VecDeque::new(),
        }),
        restore_guards: WriteGuards::default(),
        last_written_mark: AtomicU64::new(0),
    });
    let waiting = UnsentValues {
        values: Arc::clone(&values),
        ids,
        value_slots: reader,
        applied: applied_writer,
        unsent: vec![None; slots].into_boxed_slice(),
        unsent_slots: Vec::with_capacity(slots),
        epoch,
        is_restore_pending: false,
        swept_mark: 0,
        sent_mark: 0,
    };
    (values, waiting)
}

impl SharedValues {
    /// The main side. The audio thread never takes this lock.
    pub(crate) fn lock_table(&self) -> MutexGuard<'_, ValueTable> {
        self.table.lock()
    }

    /// Writes each of `values`, or none if one cannot be set, and returns their mark.
    pub(crate) fn store_values(&self, values: &[(ParamId, Normalized)]) -> Result<u64, Error> {
        let mut table = self.lock_table();
        for &(id, _) in values {
            table.writable_slot(id)?;
        }
        for &(id, value) in values {
            table.store(id, value)?;
        }
        // Under the lock, so that the marks are in the order of the writes.
        Ok(self.new_written_mark())
    }

    /// The mark of what has been written by now.
    pub(crate) fn new_written_mark(&self) -> u64 {
        let mark = next_mark();
        self.last_written_mark.fetch_max(mark, Ordering::Release);
        mark
    }

    /// A restore is asked for: every value set so far is dropped, and none is sent until the
    /// [`RestoreResult`] of its answer is dropped.
    pub(crate) fn begin_restore(&self) {
        // Before the writes it keeps back: a value set from here on is sent by no collection that
        // finds no guard.
        let guard = self.restore_guards.begin();
        let mut table = self.lock_table();
        let before = table.pending();
        table.value_slots.new_epoch();
        table.values.fill(None);
        table.pending_restores.push_back((before, guard));
    }
}

impl ValueTable {
    /// Records `value` for `id`, or says why not, as the in-process host's `set` does.
    pub(crate) fn store(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        let slot = self.writable_slot(id)?;
        self.write(slot, value);
        Ok(())
    }

    /// The slot of `id`, or why it takes no value.
    fn writable_slot(&self, id: ParamId) -> Result<usize, Error> {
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
    pub(crate) fn record_plugin_edit(&mut self, id: ParamId, value: Normalized) {
        if let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) {
            self.value_slots.write(slot, PLUGIN_OWNED_BITS);
            self.values[slot] = Some((value, self.value_slots.written()));
            self.replacement_counts[slot] += 1;
        }
    }

    /// Drops every value set that the plugin has not taken: a CLAP plugin reported new values,
    /// which take effect at once (`params.h`), or an Audio Unit did, which has them already. While
    /// a restore is unanswered nothing is dropped: what was set since it was asked for comes after
    /// the state. Returns whether the values were dropped.
    pub(crate) fn drop_all_unsent(&mut self) -> bool {
        if !self.pending_restores.is_empty() {
            return false;
        }
        for slot in 0..self.values.len() {
            self.drop_unsent_slot(slot);
        }
        true
    }

    /// Drops the value set for `id` that the plugin has not taken: an Audio Unit's own edit, which
    /// it has already. As with [`drop_all_unsent`](Self::drop_all_unsent), nothing is dropped while
    /// a restore is unanswered.
    pub(crate) fn drop_unsent_value(&mut self, id: ParamId) {
        if !self.pending_restores.is_empty() {
            return;
        }
        if let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) {
            self.drop_unsent_slot(slot);
        }
    }

    fn drop_unsent_slot(&mut self, slot: usize) {
        self.replacement_counts[slot] += 1;
        if self.values[slot].take().is_some() {
            self.value_slots.write(slot, PLUGIN_OWNED_BITS);
        }
    }

    fn write(&mut self, slot: usize, value: Normalized) {
        self.value_slots.write(slot, value.get().to_bits());
        self.values[slot] = Some((value, self.value_slots.written()));
    }

    fn pending_in_slot(&self, slot: usize) -> Option<Normalized> {
        let (value, at) = self.values[slot]?;
        (!self.applied.get().has_reached(at)).then_some(value)
    }

    /// Every parameter with what `set` answers for it whatever the value, in id order.
    pub(crate) fn writable(&self) -> Vec<(ParamId, Result<(), Error>)> {
        self.params
            .iter()
            .map(|(id, _)| (*id, self.writable_slot(*id).map(drop)))
            .collect()
    }

    /// The value set for `id` that the plugin is not known to have taken.
    pub(crate) fn pending_of(&self, id: ParamId) -> Option<Normalized> {
        let slot = self.params.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        self.pending_in_slot(slot)
    }

    /// The pending values, each with how often its parameter's value has been replaced by the
    /// plugin's: give both to [`is_replaced_since`](Self::is_replaced_since).
    pub(crate) fn pending_with_replacement_counts(&self) -> Vec<(ParamId, Normalized, u64)> {
        (0..self.params.len())
            .filter_map(|slot| {
                let value = self.pending_in_slot(slot)?;
                Some((self.params[slot].0, value, self.replacement_counts[slot]))
            })
            .collect()
    }

    /// Whether the plugin has replaced the value of `id` since it had been replaced `times`.
    pub(crate) fn is_replaced_since(&self, id: ParamId, times: u64) -> bool {
        self.params
            .binary_search_by_key(&id, |(id, _)| *id)
            .is_ok_and(|slot| self.replacement_counts[slot] != times)
    }

    /// Every value the plugin is not known to have taken, in id order.
    pub(crate) fn pending(&self) -> Vec<(ParamId, Normalized)> {
        (0..self.params.len())
            .filter_map(|slot| Some((self.params[slot].0, self.pending_in_slot(slot)?)))
            .collect()
    }

    /// The server answered the oldest unanswered restore: with `Some`, the plugin has the state,
    /// and these are the values to set on top of it; with `None` it failed, and the values from
    /// before it stand again. A value set or edited since the restore was asked for is newer, and
    /// stays.
    pub(crate) fn finish_restore(
        &mut self,
        restored: Option<Vec<(ParamId, Normalized)>>,
    ) -> RestoreResult {
        let (before, restore_guard) = match self.pending_restores.pop_front() {
            Some((before, guard)) => (before, Some(guard)),
            None => (Vec::new(), None),
        };
        let mut after = RestoreResult {
            restore_guard,
            ..RestoreResult::default()
        };
        for (id, value) in restored.unwrap_or(before) {
            match self.writable_slot(id) {
                Err(error) => after.refused.push((id, error)),
                // A later restore is on its way and replaces the value, unless it fails.
                Ok(_) if let Some((next, _)) = self.pending_restores.front_mut() => {
                    if next.iter().all(|(other, _)| *other != id) {
                        next.push((id, value));
                    }
                }
                Ok(slot) if self.values[slot].is_none() => {
                    self.write(slot, value);
                    after.set_values.push((id, value));
                }
                Ok(_) => {}
            }
        }
        after
    }
}

/// What the answer to a restore did with the values that came with it.
#[derive(Debug, Default)]
pub(crate) struct RestoreResult {
    /// Those now set.
    pub(crate) set_values: Vec<(ParamId, Normalized)>,
    /// Those the plugin takes no value for, each with why.
    pub(crate) refused: Vec<(ParamId, Error)>,
    /// The answered restore's guard: no value is sent until it is dropped, so what the plugin's
    /// side is to be told of them is told first.
    pub(crate) restore_guard: Option<WriteGuard>,
}

/// The processor's side: the values no request has carried yet. Nothing here allocates, frees,
/// locks or waits.
pub(crate) struct UnsentValues {
    values: Arc<SharedValues>,
    ids: Box<[ParamId]>,
    value_slots: SeqSlotsReader<u64>,
    applied: GaugeWriter<Generation>,
    unsent: Box<[Option<Normalized>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than
    /// `waiting`, which is the room it was allocated with.
    unsent_slots: Vec<usize>,
    epoch: Epoch,
    /// A restore was unanswered at the last [`collect_written`](Self::collect_written): what waits
    /// is kept, not sent.
    is_restore_pending: bool,
    /// The mark read before the last collection: what was written up to it has been collected.
    swept_mark: u64,
    /// The mark of the values sent so far.
    sent_mark: u64,
}

impl UnsentValues {
    fn enter_epoch(&mut self, epoch: Epoch) {
        if epoch != self.epoch {
            for slot in self.unsent_slots.drain(..) {
                self.unsent[slot] = None;
            }
            self.epoch = epoch;
        }
    }

    /// Takes what was set since the last request, to send unless a restore is waiting for its
    /// answer.
    pub(crate) fn collect_written(&mut self) {
        let UnsentValues {
            values,
            value_slots,
            unsent,
            unsent_slots,
            epoch,
            is_restore_pending,
            swept_mark,
            ..
        } = self;
        *swept_mark = values.last_written_mark.load(Ordering::Acquire);
        *is_restore_pending =
            value_slots.drain_guarded(&values.restore_guards, |slot, bits, of| {
                if of != *epoch {
                    for slot in unsent_slots.drain(..) {
                        unsent[slot] = None;
                    }
                    *epoch = of;
                }
                if bits == PLUGIN_OWNED_BITS {
                    if unsent[slot].take().is_some() {
                        unsent_slots.retain(|&other| other != slot);
                    }
                    return;
                }
                // The writer stores what a `Normalized` holds, so nothing is changed here.
                let value = Normalized::clamped(f64::from_bits(bits));
                if unsent[slot].replace(value).is_none() && unsent_slots.len() < unsent.len() {
                    unsent_slots.push(slot);
                }
            });
        // With nothing written since the epoch ended, the drain yields nothing that says so.
        let now = self.value_slots.epoch();
        self.enter_epoch(now);
    }

    /// The parameters, in order.
    pub(crate) fn ids(&self) -> impl Iterator<Item = ParamId> + '_ {
        self.ids.iter().copied()
    }

    /// The restores asked for before the values that wait were set.
    pub(crate) fn restore_count(&self) -> u32 {
        self.epoch.get()
    }

    /// Whether a value waits for a request.
    pub(crate) fn has_unsent(&self) -> bool {
        !self.unsent_slots.is_empty()
    }

    /// How many values the next request carries, `most` at most; none while a restore waits.
    pub(crate) fn sendable_count(&self, most: usize) -> usize {
        if self.is_restore_pending {
            0
        } else {
            self.unsent_slots.len().min(most)
        }
    }

    /// The first `count` values that wait.
    pub(crate) fn first_unsent(
        &self,
        count: usize,
    ) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.unsent_slots
            .iter()
            .take(count)
            .filter_map(|&slot| Some((self.ids[slot], self.unsent[slot]?)))
    }

    /// A request carried the first `count`. With nothing left, answers how far the slots are in
    /// the requests sent: what is [applied](Self::applied) once the server says the plugin has
    /// taken everything.
    /// The mark of a request with `count` values: it says all given so far only when the request
    /// carries all that waits.
    pub(crate) fn mark_of_request(&self, count: usize) -> u64 {
        match !self.is_restore_pending && count >= self.unsent_slots.len() {
            true => self.swept_mark,
            false => self.sent_mark,
        }
    }

    pub(crate) fn mark_sent(&mut self, count: usize) -> Option<Generation> {
        self.sent_mark = self.mark_of_request(count);
        let count = count.min(self.unsent_slots.len());
        for slot in self.unsent_slots.drain(..count) {
            self.unsent[slot] = None;
        }
        self.unsent_slots
            .is_empty()
            .then(|| self.value_slots.swept())
    }

    pub(crate) fn set_applied(&mut self, up_to: Generation) {
        self.applied.set(up_to);
    }
}

#[cfg(test)]
mod tests;
