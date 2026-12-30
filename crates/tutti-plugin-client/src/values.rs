//! The values set for an active plugin, from [`Controller::set`](crate::Controller::set) to the
//! processor that puts them into its requests: the in-process host's slots, one per parameter
//! with the latest value, and the generation up to which the server said the plugin has taken
//! everything.

use std::collections::BTreeMap;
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
/// A slot's bits for a value of a restored state, which the server has and gives the plugin itself
/// (a NaN too).
const SERVER_HAS_BITS: u64 = u64::MAX - 1;

/// What happened to the values, in the order the plugin's main thread comes to it: `earlier`, then
/// each of `requests` with what was set after it. Which value a parameter has is read off that
/// order, the last one first.
pub(crate) struct ValueTable {
    /// In id order, which is slot order, each with what `set` answers for it whatever the value.
    params: Box<[(ParamId, Option<Error>)]>,
    /// The changes before the oldest unanswered request.
    earlier: Changes,
    /// The restores and saves the server has not answered, oldest first.
    requests: Vec<Request>,
    /// The number of the next request.
    next_request: RequestNumber,
    /// How often each slot's value was replaced by one of the plugin's: a value taken before is
    /// stale.
    replacement_counts: Box<[u64]>,
    value_slots: SeqSlotsWriter<u64>,
    applied: Gauge<Generation>,
}

/// The last change of each slot that had one.
type Changes = BTreeMap<usize, Change>;

#[derive(Clone, Copy, Debug)]
enum Change {
    Value {
        value: Normalized,
        /// The slots' generation that includes it, or `None` while it is not in its slot: a restore
        /// came after it, or a newer value.
        written: Option<Generation>,
        /// It came with a restored state: the server gives it to the plugin, and the slot says
        /// so in its place.
        at_server: bool,
    },
    /// The plugin has a value of its own, newer than those before.
    PluginOwned,
}

impl Change {
    /// The value, unless the plugin had taken it by `applied`.
    fn pending(self, applied: Generation) -> Option<Normalized> {
        match self {
            Change::Value { value, written, .. } => {
                let is_applied = written.is_some_and(|written| applied.has_reached(written));
                (!is_applied).then_some(value)
            }
            Change::PluginOwned => None,
        }
    }
}

/// Tells one request from another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RequestNumber(u64);

/// A request the server has not answered.
struct Request {
    number: RequestNumber,
    kind: RequestKind,
    /// What was set after it.
    changes: Changes,
}

enum RequestKind {
    /// Replaces every value by those of `restored`, which are set once the plugin has the state.
    Restore {
        restored: BTreeMap<usize, Normalized>,
        guard: WriteGuard,
    },
    /// Asked for when the plugin had taken what was written by `applied`.
    Save { applied: Generation },
}

impl Request {
    fn is_restore(&self) -> bool {
        matches!(self.kind, RequestKind::Restore { .. })
    }

    /// Whether neither it nor anything set after it gives `slot` a value.
    fn leaves(&self, slot: usize) -> bool {
        !self.is_restore() && !self.changes.contains_key(&slot)
    }
}

/// `values`, with those of `over` in place of their parameter's, in id order. `over` is in id
/// order.
pub(crate) fn merge_values(
    values: &mut Vec<(ParamId, Normalized)>,
    over: Vec<(ParamId, Normalized)>,
) {
    values.retain(|(id, _)| over.binary_search_by_key(id, |(id, _)| *id).is_err());
    values.extend(over);
    values.sort_by_key(|(id, _)| *id);
}

/// The two ends of an activation's values. `refusals` is what the server listed.
pub(crate) fn channel(
    mut refusals: Vec<(ParamId, Option<Error>)>,
) -> (Arc<SharedValues>, UnsentValues) {
    refusals.sort_by_key(|(id, _)| *id);
    refusals.dedup_by_key(|(id, _)| *id);
    let ids: Box<[ParamId]> = refusals.iter().map(|(id, _)| *id).collect();
    let params: Box<[_]> = refusals.into();
    let slots = ids.len();
    let (value_slots, reader) = seq_slots::<u64>(slots);
    let (applied_writer, applied) = gauge(value_slots.written());
    let epoch = reader.epoch();
    let values = Arc::new(SharedValues {
        table: Mutex::new(ValueTable {
            params,
            earlier: Changes::new(),
            requests: Vec::new(),
            next_request: RequestNumber::default(),
            replacement_counts: vec![0; slots].into_boxed_slice(),
            value_slots,
            applied,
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
        server_has: ServerHas::Nothing,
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

    /// A restore is asked for, which sets `restored` on top of its state: every value set so far
    /// is dropped, and none is sent until the [`RestoreResult`] of its answer is dropped. The
    /// answer goes to [`finish_restore`](ValueTable::finish_restore) with the number returned.
    pub(crate) fn begin_restore(&self, restored: Vec<(ParamId, Normalized)>) -> RequestNumber {
        // Before the writes it keeps back: a value set from here on is sent by no collection that
        // finds no guard.
        let guard = self.restore_guards.begin();
        let mut table = self.lock_table();
        table.unwrite_pending();
        table.value_slots.new_epoch();
        // Of two values for one parameter the last stands, as the server sets them in order. Those
        // it takes no value for are the server's to report.
        let mut values = BTreeMap::new();
        for (id, value) in restored {
            if let Ok(slot) = table.writable_slot(id) {
                values.insert(slot, value);
            }
        }
        table.push_request(RequestKind::Restore {
            restored: values,
            guard,
        })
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
            Some(refused) => Err(refused.clone()),
            None => Ok(slot),
        }
    }

    /// Records a value the plugin's side gave a VST 3 parameter, an edit of its user's: it is
    /// pending, in place of an earlier one, until an answer to a later request says the plugin has
    /// taken everything. An earlier one that no request has carried yet is not sent.
    ///
    /// The server sends an edit before the answer to what it does next, so the edit comes before
    /// every unanswered request, and before what was set after one. Returns whether it is the
    /// parameter's newest value all the same.
    pub(crate) fn record_plugin_edit(&mut self, id: ParamId, value: Normalized) -> bool {
        let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) else {
            return true;
        };
        self.replacement_counts[slot] += 1;
        let is_newest = self.requests.iter().all(|request| request.leaves(slot));
        let written = is_newest.then(|| self.write_plugin_owned(slot));
        let at_server = false;
        self.earlier.insert(
            slot,
            Change::Value {
                value,
                written,
                at_server,
            },
        );
        is_newest
    }

    /// Drops every value set that the plugin has not taken: a CLAP plugin reported new values,
    /// which take effect at once (`params.h`), or an Audio Unit did, which has them already.
    ///
    /// The server says so before the answer to what it does next, so the plugin had the new values
    /// before every unanswered request, and a save has none of those dropped. What was set since a
    /// restore was asked for comes after the state, and stays. Returns whether no restore is
    /// unanswered, and so nothing newer is left.
    pub(crate) fn drop_all_unsent(&mut self) -> bool {
        for slot in 0..self.params.len() {
            self.drop_unsent_slot(slot);
        }
        !self.is_restoring()
    }

    /// Drops the value set for `id` that the plugin has not taken, as
    /// [`drop_all_unsent`](Self::drop_all_unsent) does all of them: an Audio Unit's own edit, which
    /// it has already. Returns the same.
    pub(crate) fn drop_unsent_value(&mut self, id: ParamId) -> bool {
        if let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) {
            self.drop_unsent_slot(slot);
        }
        !self.is_restoring()
    }

    fn drop_unsent_slot(&mut self, slot: usize) {
        let oldest_restore = self.requests.iter().position(Request::is_restore);
        let newest = self.last_change(slot, self.requests.len());
        if oldest_restore.is_none() && matches!(newest, Some(Change::Value { .. })) {
            self.value_slots.write(slot, PLUGIN_OWNED_BITS);
        }
        // A value that comes after a restore is still the parameter's.
        if oldest_restore.is_none() || newest.is_none() {
            self.replacement_counts[slot] += 1;
        }
        // A plugin that says its values changed while it loads a state, and then refuses the state,
        // drops what was set before that restore too: only the server could tell the two apart.
        self.earlier.insert(slot, Change::PluginOwned);
        let before_restore = oldest_restore.unwrap_or(self.requests.len());
        for request in &mut self.requests[..before_restore] {
            request.changes.remove(&slot);
        }
    }

    fn write_plugin_owned(&mut self, slot: usize) -> Generation {
        self.value_slots.write(slot, PLUGIN_OWNED_BITS);
        self.value_slots.written()
    }

    fn is_restoring(&self) -> bool {
        self.requests.iter().any(Request::is_restore)
    }

    fn write(&mut self, slot: usize, value: Normalized) {
        self.value_slots.write(slot, value.get().to_bits());
        let written = Some(self.value_slots.written());
        self.newest_changes().insert(
            slot,
            Change::Value {
                value,
                written,
                at_server: false,
            },
        );
    }

    /// The changes since the newest unanswered request.
    fn newest_changes(&mut self) -> &mut Changes {
        match self.requests.last_mut() {
            Some(request) => &mut request.changes,
            None => &mut self.earlier,
        }
    }

    fn push_request(&mut self, kind: RequestKind) -> RequestNumber {
        let number = self.next_request;
        self.next_request = RequestNumber(number.0 + 1);
        self.requests.push(Request {
            number,
            kind,
            changes: Changes::new(),
        });
        number
    }

    /// The last change of `slot` in `earlier` and the first `count` requests. An unanswered restore
    /// is taken to succeed.
    fn last_change(&self, slot: usize, count: usize) -> Option<Change> {
        for request in self.requests[..count].iter().rev() {
            if let Some(change) = request.changes.get(&slot) {
                return Some(*change);
            }
            if let RequestKind::Restore { restored, .. } = &request.kind {
                let value = *restored.get(&slot)?;
                return Some(Change::Value {
                    value,
                    written: None,
                    at_server: true,
                });
            }
        }
        self.earlier.get(&slot).copied()
    }

    /// The value of `slot` that the plugin is not known to have taken.
    fn pending_in_slot(&self, slot: usize) -> Option<Normalized> {
        self.last_change(slot, self.requests.len())?
            .pending(self.applied.get())
    }

    /// The slots are emptied for a restore: no value the plugin has not taken is in one any more.
    fn unwrite_pending(&mut self) {
        let applied = self.applied.get();
        let later = self.requests.iter_mut().map(|request| &mut request.changes);
        for change in std::iter::once(&mut self.earlier)
            .chain(later)
            .flat_map(Changes::values_mut)
        {
            let is_pending = change.pending(applied).is_some();
            if let Change::Value { written, .. } = change
                && is_pending
            {
                *written = None;
            }
        }
    }

    /// Writes each value that is in no slot and is its parameter's newest, unless a restore comes
    /// after it, and returns whether any
    /// of them can be set. Each keeps its place in the order.
    fn write_newest(&mut self) -> bool {
        let ValueTable {
            params,
            earlier,
            requests,
            value_slots,
            ..
        } = self;
        let newest_restore = requests.iter().rposition(Request::is_restore);
        let earlier = newest_restore.is_none().then_some(earlier);
        let mut since: Vec<&mut Changes> = requests[newest_restore.unwrap_or(0)..]
            .iter_mut()
            .map(|request| &mut request.changes)
            .rev()
            .chain(earlier)
            .collect();
        let mut has_set = false;
        for (slot, (_, refused)) in params.iter().enumerate() {
            if let Some(Change::Value {
                value,
                written,
                at_server,
            }) = since.iter_mut().find_map(|changes| changes.get_mut(&slot))
                && written.is_none()
            {
                // A read-only parameter's value is an edit, which the plugin has.
                if refused.is_some() {
                    value_slots.write(slot, PLUGIN_OWNED_BITS);
                } else if *at_server {
                    // The server gives it to the plugin, so no request carries it, and it waits
                    // here until the server says the plugin has taken everything.
                    value_slots.write(slot, SERVER_HAS_BITS);
                    has_set = true;
                } else {
                    value_slots.write(slot, value.get().to_bits());
                    has_set = true;
                }
                *written = Some(value_slots.written());
            }
        }
        has_set
    }

    /// A save is asked for. Its answer goes to [`finish_save`](Self::finish_save) with the number
    /// returned.
    pub(crate) fn begin_save(&mut self) -> RequestNumber {
        let applied = self.applied.get();
        self.push_request(RequestKind::Save { applied })
    }

    /// The save `number` was answered, or could not be asked for. Returns the values its state is to
    /// have beside what the plugin saved, in id order: those from before the save that the plugin
    /// had not taken when it was asked for.
    pub(crate) fn finish_save(&mut self, number: RequestNumber) -> Vec<(ParamId, Normalized)> {
        let Some(index) = self.position(number) else {
            return Vec::new();
        };
        let mut values = Vec::new();
        if let RequestKind::Save { applied } = self.requests[index].kind {
            values.extend((0..self.params.len()).filter_map(|slot| {
                let value = self.last_change(slot, index)?.pending(applied)?;
                Some((self.params[slot].0, value))
            }));
        }
        let changes = self.requests.remove(index).changes;
        self.changes_before(index).extend(changes);
        values
    }

    /// Where the unanswered request `number` is. The server answers the oldest first, but one that
    /// cannot be sent ends at once, and all end in any order when the server does.
    fn position(&self, number: RequestNumber) -> Option<usize> {
        self.requests
            .iter()
            .position(|request| request.number == number)
    }

    /// The changes right before the request at `index`.
    fn changes_before(&mut self, index: usize) -> &mut Changes {
        match index.checked_sub(1) {
            Some(before) => &mut self.requests[before].changes,
            None => &mut self.earlier,
        }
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

    /// The server says the plugin takes no value for `refused`, of those the restore `number`
    /// brought: they are not to be listed as waiting.
    pub(crate) fn drop_restored(
        &mut self,
        number: RequestNumber,
        refused: impl Iterator<Item = ParamId>,
    ) {
        let Some(index) = self.position(number) else {
            return;
        };
        let RequestKind::Restore { restored, .. } = &mut self.requests[index].kind else {
            return;
        };
        for id in refused {
            if let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) {
                restored.remove(&slot);
            }
        }
    }

    /// The restore `number` was answered, or could not be asked for. If the
    /// plugin has the state, there are the `edits` its user made since it began to load it, and the
    /// values that came with the state are set on top of both; if not, it is as if the restore had
    /// not been asked for.
    pub(crate) fn finish_restore(
        &mut self,
        number: RequestNumber,
        edits: Option<&[(ParamId, Normalized)]>,
    ) -> RestoreResult {
        let Some(index) = self.position(number) else {
            return RestoreResult::default();
        };
        let Request { kind, changes, .. } = self.requests.remove(index);
        let RequestKind::Restore { restored, guard } = kind else {
            return RestoreResult::default();
        };
        if let Some(edits) = edits {
            let mut left: Changes = (0..self.params.len())
                .map(|slot| (slot, Change::PluginOwned))
                .collect();
            for &(id, value) in edits {
                let Ok(slot) = self.params.binary_search_by_key(&id, |(id, _)| *id) else {
                    continue;
                };
                // As in `record_plugin_edit`, unless something newer is there.
                let is_newest = !restored.contains_key(&slot)
                    && !changes.contains_key(&slot)
                    && (self.requests[index..].iter()).all(|request| request.leaves(slot));
                let written = is_newest.then(|| self.write_plugin_owned(slot));
                let at_server = false;
                left.insert(
                    slot,
                    Change::Value {
                        value,
                        written,
                        at_server,
                    },
                );
            }
            left.extend(restored.into_iter().map(|(slot, value)| {
                let (written, at_server) = (None, true);
                (
                    slot,
                    Change::Value {
                        value,
                        written,
                        at_server,
                    },
                )
            }));
            *self.changes_before(index) = left;
        }
        self.changes_before(index).extend(changes);
        let has_written = self.write_newest();
        RestoreResult {
            has_written,
            restore_guard: Some(guard),
        }
    }
}

/// What the answer to a restore left for the processor.
#[derive(Debug, Default)]
pub(crate) struct RestoreResult {
    /// Whether the slots got anything, which calls for a new mark.
    pub(crate) has_written: bool,
    /// The answered restore's guard: no value is sent until it is dropped.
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
    server_has: ServerHas,
}

/// Whether the server has values of a restored state that no block has confirmed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ServerHas {
    Nothing,
    /// No request has been sent since they were heard of.
    Values,
    /// The answer to the request sent since says whether the plugin has them.
    ValuesAsked,
}

impl UnsentValues {
    fn enter_epoch(&mut self, epoch: Epoch) {
        if epoch != self.epoch {
            for slot in self.unsent_slots.drain(..) {
                self.unsent[slot] = None;
            }
            self.epoch = epoch;
            self.server_has = ServerHas::Nothing;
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
            server_has,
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
                    *server_has = ServerHas::Nothing;
                }
                if bits == SERVER_HAS_BITS {
                    *server_has = ServerHas::Values;
                }
                if bits == PLUGIN_OWNED_BITS || bits == SERVER_HAS_BITS {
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
        if self.server_has == ServerHas::Values {
            self.server_has = ServerHas::ValuesAsked;
        }
        self.sent_mark = self.mark_of_request(count);
        let count = count.min(self.unsent_slots.len());
        for slot in self.unsent_slots.drain(..count) {
            self.unsent[slot] = None;
        }
        self.unsent_slots
            .is_empty()
            .then(|| self.value_slots.swept())
    }

    /// Whether the server has values of a restored state that the plugin may not have taken.
    pub(crate) fn has_server_values(&self) -> bool {
        self.server_has != ServerHas::Nothing
    }

    /// The server says the plugin has taken every value.
    pub(crate) fn confirm_server_values(&mut self) {
        if self.server_has == ServerHas::ValuesAsked {
            self.server_has = ServerHas::Nothing;
        }
    }

    pub(crate) fn set_applied(&mut self, up_to: Generation) {
        self.applied.set(up_to);
    }
}

#[cfg(test)]
mod tests;
