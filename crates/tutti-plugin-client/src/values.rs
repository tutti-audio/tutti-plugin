//! The values set for an active plugin, from [`Controller::set`](crate::Controller::set) to the
//! processor that puts them into its requests: the in-process host's slots, one per parameter
//! with the latest value and its turn.
//!
//! What the plugin has is read off the [`TurnTable`] that the server shares with this side: a
//! value is pending while its turn is newer than what the table has of its parameter.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard};

use tutti_param::ParamId;
use tutti_plugin_types::turn_table::{self, PushedReader, PushedWriter, STEP, TurnTable, pushed};
use tutti_plugin_types::{Error, ErrorKind};
use tutti_rt_lock::Mutex;
use tutti_rt_seqlock::{SeqSlotsReader, SeqSlotsWriter, WriteGuard, WriteGuards, seq_slots};
use tutti_units::Normalized;

use crate::reports::next_mark;

/// What the main side, the audio side and the thread that completes a restore share.
pub(crate) struct SharedValues {
    table: Mutex<ValueTable>,
    turns: Turns,
    /// The restores asked for so far.
    restores_asked: AtomicU64,
    /// A guard for each restore the server has not answered. While there is one, no value is sent:
    /// one set after a restore was asked for must reach the plugin after the state.
    restore_guards: WriteGuards,
    /// The mark of the last values written.
    last_written_mark: AtomicU64,
}

/// Draws turns from the table the server shares. Nothing here locks or allocates.
struct Turns {
    turn_table: TurnTable,
    /// The newest turn drawn here.
    last: AtomicU64,
}

/// How far a turn drawn can be from the one before it: the counter is in memory the server writes,
/// and one further off is not believed.
const MOST_AHEAD: u64 = 1 << 32;

impl Turns {
    fn draw(&self) -> u64 {
        let turn = self.turn_table.draw();
        let before = self.last.fetch_max(turn, Ordering::Relaxed);
        if turn.abs_diff(before) <= MOST_AHEAD {
            turn
        } else {
            self.last
                .store(before.wrapping_add(STEP), Ordering::Relaxed);
            before.wrapping_add(STEP)
        }
    }
}

/// In a slot, a value the plugin's side gave: it is not sent, and no older one is after it. No
/// `Normalized` has these bits.
const PLUGIN_OWNED_BITS: u64 = u64::MAX;
/// A slot's bits for a value of a restored state, which the server has and gives the plugin itself
/// (a NaN too).
const SERVER_HAS_BITS: u64 = u64::MAX - 1;

/// One slot: the bits of a value, or of one of the two above, and its turn.
type ValueAndTurn = [u64; 2];

/// The turn of a value the controller refused, and what the server still had for the plugin then,
/// with its turn.
type Refusal = (u64, Option<(Normalized, u64)>);

/// What the app did to each parameter, and the restores the server has not answered.
pub(crate) struct ValueTable {
    /// In id order, which is slot order, each with what `set` answers for it whatever the value.
    params: Box<[(ParamId, Option<Error>)]>,
    turn_table: TurnTable,
    /// The last value pushed for each parameter in a block that was sent and has not failed, with
    /// that block's turn. Written on the audio thread, which never takes this table's lock.
    pushed: Box<[PushedReader]>,
    /// The last value each parameter was given, here or by the plugin's side.
    cells: Box<[Option<GivenValue>]>,
    /// The last value of each parameter the controller refused: its turn, and what the server still
    /// had for the plugin then.
    refused: Box<[Option<Refusal>]>,
    /// The restores the server has not answered, oldest first.
    loads: Vec<Load>,
    /// The number of the next restore.
    next_request: RequestNumber,
    value_slots: SeqSlotsWriter<ValueAndTurn>,
}

/// A value a parameter was given.
#[derive(Clone, Copy)]
struct GivenValue {
    value: Normalized,
    turn: u64,
    /// The plugin's side gave it. Its turn says when the server heard of it, which for one from
    /// before a restore may be after the restore was asked for.
    is_edit: bool,
}

impl GivenValue {
    /// Whether `load` replaces it, if it succeeds. An edit made while the plugin loads has the
    /// turn of the load's values; any other was made before the load.
    fn is_replaced_by(self, load: &Load) -> bool {
        match self.is_edit {
            true => self.turn != load.turn_of_values(),
            false => self.turn < load.turn,
        }
    }
}

/// Tells one request from another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RequestNumber(u64);

/// A restore the server has not answered.
struct Load {
    number: RequestNumber,
    /// What was set before this turn is replaced by the state, if the restore succeeds.
    turn: u64,
    /// The values that are set once the plugin has the state.
    restored: BTreeMap<usize, Normalized>,
    guard: WriteGuard,
}

impl Load {
    /// The turn of the values it sets.
    fn turn_of_values(&self) -> u64 {
        turn_table::in_load(self.turn)
    }
}

/// The values that were pending when a save or a read was asked for.
pub(crate) struct Snapshot(Vec<PendingValue>);

struct PendingValue {
    slot: usize,
    value: Normalized,
    turn: u64,
    /// For a value of a restore that was unanswered: the plugin has it only if it has the state.
    load: Option<u64>,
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

/// The two ends of an activation's values. `refusals` is what the server listed, and `turn_table`
/// the table it shares.
pub(crate) fn channel(
    mut refusals: Vec<(ParamId, Option<Error>)>,
    turn_table: TurnTable,
) -> (Arc<SharedValues>, UnsentValues) {
    refusals.sort_by_key(|(id, _)| *id);
    refusals.dedup_by_key(|(id, _)| *id);
    let ids: Box<[ParamId]> = refusals.iter().map(|(id, _)| *id).collect();
    let params: Box<[_]> = refusals.into();
    let slots = ids.len();
    let (value_slots, reader) = seq_slots::<ValueAndTurn>(slots);
    let (pushed_writers, pushed_readers): (Vec<_>, Vec<_>) = (0..slots).map(|_| pushed()).unzip();
    let values = Arc::new(SharedValues {
        table: Mutex::new(ValueTable {
            params,
            turn_table: turn_table.clone(),
            pushed: pushed_readers.into(),
            cells: vec![None; slots].into_boxed_slice(),
            refused: vec![None; slots].into_boxed_slice(),
            loads: Vec::new(),
            next_request: RequestNumber::default(),
            value_slots,
        }),
        turns: Turns {
            turn_table,
            last: AtomicU64::new(0),
        },
        restores_asked: AtomicU64::new(0),
        restore_guards: WriteGuards::default(),
        last_written_mark: AtomicU64::new(0),
    });
    let waiting = UnsentValues {
        values: Arc::clone(&values),
        ids,
        value_slots: reader,
        unsent: vec![None; slots].into_boxed_slice(),
        unsent_slots: Vec::with_capacity(slots),
        is_restore_pending: false,
        pushed_values: vec![None; slots].into_boxed_slice(),
        pushed_writers: pushed_writers.into(),
        restores_seen: 0,
        swept_mark: 0,
        sent_mark: 0,
        is_asked_first: false,
        asked: vec![0; slots].into_boxed_slice(),
        unconfirmed: UnconfirmedRestore::Nothing,
    };
    (values, waiting)
}

impl SharedValues {
    /// The main side. The audio thread never takes this lock.
    pub(crate) fn lock_table(&self) -> MutexGuard<'_, ValueTable> {
        self.table.lock()
    }

    /// The turn of a value the plugin's side gave that is to be told: see
    /// [`ValueTable::record_plugin_edit`].
    pub(crate) fn record_plugin_edit(&self, id: ParamId, value: Normalized, turn: u64) -> bool {
        let mut table = self.lock_table();
        let is_pushed_since = table
            .slot(id)
            .and_then(|slot| table.pushed[slot].read())
            .is_some_and(|(_, pushed)| pushed > turn);
        !is_pushed_since && table.record_plugin_edit(id, value, turn)
    }

    /// The turn of a new act. Lock-free.
    pub(crate) fn draw(&self) -> u64 {
        self.turns.draw()
    }

    /// Records `value` for `id` and returns its turn, or says why not, as the in-process host's
    /// `set` does.
    pub(crate) fn store(&self, id: ParamId, value: Normalized) -> Result<u64, Error> {
        let mut table = self.lock_table();
        let slot = table.writable_slot(id)?;
        let turn = self.draw();
        table.write(slot, value, turn);
        Ok(turn)
    }

    /// Writes each of `values`, or none if one cannot be set, and returns their mark and each
    /// with its turn.
    #[expect(clippy::type_complexity, reason = "the mark and what was written")]
    pub(crate) fn store_values(
        &self,
        values: &[(ParamId, Normalized)],
    ) -> Result<(u64, Vec<(ParamId, Normalized, u64)>), Error> {
        let mut table = self.lock_table();
        for &(id, _) in values {
            table.writable_slot(id)?;
        }
        let mut written = Vec::with_capacity(values.len());
        for &(id, value) in values {
            let slot = table.writable_slot(id)?;
            let turn = self.draw();
            table.write(slot, value, turn);
            written.push((id, value, turn));
        }
        // Under the lock, so that the marks are in the order of the writes.
        Ok((self.new_written_mark(), written))
    }

    /// The mark of what has been written by now.
    pub(crate) fn new_written_mark(&self) -> u64 {
        let mark = next_mark();
        self.last_written_mark.fetch_max(mark, Ordering::Release);
        mark
    }

    /// A restore is asked for, which sets `restored` on top of its state: no value is sent until
    /// the [`RestoreResult`] of its answer is dropped. The answer goes to
    /// [`finish_restore`](ValueTable::finish_restore) with the number returned, beside which is the
    /// restore's turn.
    pub(crate) fn begin_restore(
        &self,
        restored: Vec<(ParamId, Normalized)>,
    ) -> (RequestNumber, u64) {
        // Before the lock: a value set from here on is sent by no collection that finds no guard.
        let guard = self.restore_guards.begin();
        let mut table = self.lock_table();
        // Of two values for one parameter the last stands, as the server sets them in order. Those
        // it takes no value for are the server's to report.
        let mut values = BTreeMap::new();
        for (id, value) in restored {
            if let Ok(slot) = table.writable_slot(id) {
                values.insert(slot, value);
            }
        }
        let turn = self.draw();
        // After the guard is up: who sees this count sees the guard, or that it has ended.
        self.restores_asked.fetch_add(1, Ordering::Release);
        let number = table.next_request;
        table.next_request = RequestNumber(number.0 + 1);
        table.loads.push(Load {
            number,
            turn,
            restored: values,
            guard,
        });
        (number, turn)
    }
}

impl ValueTable {
    /// The controller refused the value of `turn` given to `id`: it was never a value of the
    /// plugin's. `before` is what still waits for the plugin in the server, with its turn.
    pub(crate) fn remove_refused_value(
        &mut self,
        id: ParamId,
        turn: u64,
        before: Option<(Normalized, u64)>,
    ) {
        let Some(slot) = self.slot(id) else {
            return;
        };
        self.refused[slot] = Some((turn, before));
        // One given since stands.
        if self.cells[slot].is_none_or(|given| given.turn != turn) {
            return;
        }
        match before {
            Some((value, turn)) => self.write(slot, value, turn),
            None => {
                self.cells[slot] = None;
                self.value_slots.write(slot, [PLUGIN_OWNED_BITS, turn]);
            }
        }
    }

    /// The slot of `id`, or why it takes no value.
    fn writable_slot(&self, id: ParamId) -> Result<usize, Error> {
        let slot = self.slot(id).ok_or_else(|| {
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

    fn slot(&self, id: ParamId) -> Option<usize> {
        self.params.binary_search_by_key(&id, |(id, _)| *id).ok()
    }

    fn write(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.cells[slot] = Some(GivenValue {
            value,
            turn,
            is_edit: false,
        });
        self.value_slots.write(slot, [value.get().to_bits(), turn]);
    }

    /// Records a value the plugin's side gave a parameter, an edit of its user's or one the server
    /// set at the activation, the act of `turn`. An older one that no request has carried is not
    /// sent. Returns whether nothing newer is there, so that the edit is to be told.
    pub(crate) fn record_plugin_edit(&mut self, id: ParamId, value: Normalized, turn: u64) -> bool {
        let Some(slot) = self.slot(id) else {
            return true;
        };
        let is_newest = self.turn_table.turn_of(slot) <= turn
            && self.cells[slot].is_none_or(|given| given.turn <= turn)
            && self.loads.iter().all(|load| load.turn < turn);
        if is_newest {
            self.cells[slot] = Some(GivenValue {
                value,
                turn,
                is_edit: true,
            });
            self.value_slots.write(slot, [PLUGIN_OWNED_BITS, turn]);
        }
        is_newest
    }

    /// The value `slot` is to have, with its turn: the last one set, or, under a restore that
    /// replaces it, the restore's.
    fn effective(&self, slot: usize) -> Option<(Normalized, u64)> {
        let cell = self.cells[slot];
        match self.loads.last() {
            Some(load) if cell.is_none_or(|given| given.is_replaced_by(load)) => {
                let value = *load.restored.get(&slot)?;
                Some((value, load.turn_of_values()))
            }
            _ => cell.map(|given| (given.value, given.turn)),
        }
    }

    /// The value a block was sent with for `slot`, with its turn.
    fn pushed_in_slot(&self, slot: usize) -> Option<(Normalized, u64)> {
        let (bits, turn) = self.pushed[slot].read()?;
        // The writer stores what a `Normalized` holds, so nothing is changed here.
        Some((Normalized::clamped(f64::from_bits(bits)), turn))
    }

    /// The value of `slot` that the plugin is not known to have taken: the newer of what was set
    /// and what a block was sent with.
    fn pending_in_slot(&self, slot: usize) -> Option<Normalized> {
        Some(self.pending_and_turn(slot)?.0)
    }

    /// [`pending_in_slot`](Self::pending_in_slot) with the turn of the value.
    fn pending_and_turn(&self, slot: usize) -> Option<(Normalized, u64)> {
        // A push from before a restore that is unanswered is replaced by it.
        let pushed = self
            .pushed_in_slot(slot)
            .filter(|&(_, turn)| self.loads.last().is_none_or(|load| turn > load.turn));
        let (value, turn) = self
            .effective(slot)
            .into_iter()
            .chain(pushed)
            .max_by_key(|&(_, turn)| turn)?;
        self.turn_table
            .is_newer(slot, turn)
            .then_some((value, turn))
    }

    /// The values pending now, to be asked again with
    /// [`pending_of_snapshot`](Self::pending_of_snapshot) once a save or a read is answered.
    pub(crate) fn snapshot(&self) -> Snapshot {
        let mut taken = Vec::new();
        for slot in 0..self.params.len() {
            // Both what is here and what a restore brings: which of them the plugin has is known
            // once the restore is answered.
            let cell = self.cells[slot].map(|given| (given.value, given.turn, None));
            let restored = self.loads.iter().filter_map(|load| {
                let value = *load.restored.get(&slot)?;
                Some((value, load.turn_of_values(), Some(load.turn)))
            });
            // A push is taken also under a restore: should that fail, it stands.
            let pushed = self
                .pushed_in_slot(slot)
                .map(|(value, turn)| (value, turn, None));
            for (value, turn, load) in cell.into_iter().chain(restored).chain(pushed) {
                if self.turn_table.is_newer(slot, turn) {
                    taken.push(PendingValue {
                        slot,
                        value,
                        turn,
                        load,
                    });
                }
            }
        }
        Snapshot(taken)
    }

    /// Of `snapshot`, what the plugin still did not have when its table read `turn_table`, in slot
    /// order, the newest of each parameter, in id order.
    pub(crate) fn pending_of_snapshot(
        &self,
        snapshot: &Snapshot,
        turn_table: impl Fn(usize) -> u64,
    ) -> Vec<(ParamId, Normalized)> {
        let mut newest = BTreeMap::new();
        for taken in &snapshot.0 {
            // One refused since the snapshot was taken leaves what was there before it.
            let (turn, value) = match self.refused[taken.slot] {
                Some((turn, Some((value, before)))) if turn == taken.turn => (before, value),
                Some((turn, None)) if turn == taken.turn => continue,
                _ => (taken.turn, taken.value),
            };
            let has = turn_table(taken.slot);
            if turn <= has || taken.load.is_some_and(|load| has < load) {
                continue;
            }
            let entry = newest.entry(taken.slot).or_insert((turn, value));
            if turn >= entry.0 {
                *entry = (turn, value);
            }
        }
        newest
            .into_iter()
            .map(|(slot, (_, value))| (self.params[slot].0, value))
            .collect()
    }

    /// What the table has of the parameter in `slot`.
    pub(crate) fn table_turn(&self, slot: usize) -> u64 {
        self.turn_table.turn_of(slot)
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
        self.pending_in_slot(self.slot(id)?)
    }

    /// [`pending`](Self::pending) with each value's turn, by which the server knows whether it
    /// has something newer.
    pub(crate) fn pending_with_turns(&self) -> Vec<(ParamId, Normalized, u64)> {
        (0..self.params.len())
            .filter_map(|slot| {
                let (value, turn) = self.pending_and_turn(slot)?;
                Some((self.params[slot].0, value, turn))
            })
            .collect()
    }

    /// Of [`pending_with_turns`](Self::pending_with_turns), those a block was sent with, which the
    /// server may never have run.
    pub(crate) fn pushed_with_turns(&self) -> Vec<(ParamId, Normalized, u64)> {
        (0..self.params.len())
            .filter_map(|slot| {
                let (value, turn) = self.pending_and_turn(slot)?;
                let (_, pushed) = self.pushed_in_slot(slot)?;
                (pushed == turn).then_some((self.params[slot].0, value, turn))
            })
            .collect()
    }

    /// Every value the plugin is not known to have taken, in id order.
    pub(crate) fn pending(&self) -> Vec<(ParamId, Normalized)> {
        (0..self.params.len())
            .filter_map(|slot| Some((self.params[slot].0, self.pending_in_slot(slot)?)))
            .collect()
    }

    /// The restore `number` was answered, or could not be asked for. If the plugin has the state,
    /// `refused` are the values it takes none of, and the others are set on it; if not, it is as if
    /// the restore had not been asked for.
    pub(crate) fn finish_restore(
        &mut self,
        number: RequestNumber,
        refused: Option<&[(ParamId, Error)]>,
    ) -> RestoreResult {
        let Some(index) = self.loads.iter().position(|load| load.number == number) else {
            return RestoreResult::default();
        };
        let load = self.loads.remove(index);
        let turn = load.turn_of_values();
        if let Some(refused) = refused {
            for cell in &mut self.cells {
                if cell.is_some_and(|given| given.is_edit && given.is_replaced_by(&load)) {
                    *cell = None;
                }
            }
            for (&slot, &value) in &load.restored {
                let is_refused = refused.iter().any(|&(id, _)| id == self.params[slot].0);
                let is_newer = |given: GivenValue| !given.is_edit && given.turn > turn;
                if is_refused || self.cells[slot].is_some_and(is_newer) {
                    continue;
                }
                self.cells[slot] = Some(GivenValue {
                    value,
                    turn,
                    is_edit: false,
                });
                // The server gives it to the plugin, so no request carries it.
                self.value_slots.write(slot, [SERVER_HAS_BITS, turn]);
            }
        }
        RestoreResult {
            has_written: !self.pending().is_empty(),
            restore_guard: Some(load.guard),
        }
    }
}

/// What the answer to a restore left for the processor.
#[derive(Debug, Default)]
pub(crate) struct RestoreResult {
    /// Whether values are pending, which calls for a new mark.
    pub(crate) has_written: bool,
    /// The answered restore's guard: no value is sent until it is dropped.
    pub(crate) restore_guard: Option<WriteGuard>,
}

/// The processor's side: the values no request has carried yet. Nothing here allocates, frees,
/// locks or waits.
pub(crate) struct UnsentValues {
    values: Arc<SharedValues>,
    ids: Box<[ParamId]>,
    value_slots: SeqSlotsReader<ValueAndTurn>,
    unsent: Box<[Option<(Normalized, u64)>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than
    /// `waiting`, which is the room it was allocated with.
    unsent_slots: Vec<usize>,
    /// A restore was unanswered at the last [`collect_written`](Self::collect_written): what waits
    /// is kept, not sent.
    is_restore_pending: bool,
    /// The last value pushed for each parameter, with its block's turn: one pushed while a
    /// restore is unanswered may have run before the state was loaded, and is then sent again.
    pushed_values: Box<[Option<(Normalized, u64)>]>,
    /// The same for the main side, which lists a value from its block's send until the plugin has
    /// run it.
    pushed_writers: Box<[PushedWriter]>,
    /// The restores whose pushed values have been sent again.
    restores_seen: u64,
    /// The mark read before the last collection: what was written up to it has been collected.
    swept_mark: u64,
    /// The mark of the values sent so far.
    sent_mark: u64,
    unconfirmed: UnconfirmedRestore,
    /// A VST 3 controller is asked first: the server gives the processor a set value, and no
    /// request of the processor's carries it.
    is_asked_first: bool,
    /// Then the turn of the value set last in each slot, or 0.
    asked: Box<[u64]>,
}

/// Whether the server has values of a restored state that no block has confirmed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnconfirmedRestore {
    Nothing,
    /// No request has been sent since they were heard of.
    Values,
    /// The answer to the request sent since says whether the plugin has them.
    ValuesAsked,
}

impl UnsentValues {
    /// Leaves what is set to the server's controller, which is asked first.
    pub(crate) fn ask_controller_first(&mut self) {
        self.is_asked_first = true;
    }

    /// Whether a value left to the controller still waits for the plugin.
    pub(crate) fn has_values_with_controller(&self) -> bool {
        let turn_table = &self.values.turns.turn_table;
        (0..self.asked.len())
            .any(|slot| self.asked[slot] > 0 && turn_table.is_newer(slot, self.asked[slot]))
    }

    /// Takes what was set since the last request, to send unless a restore is waiting for its
    /// answer.
    pub(crate) fn collect_written(&mut self) {
        let UnsentValues {
            values,
            value_slots,
            unsent,
            unsent_slots,
            is_restore_pending,
            pushed_values,
            restores_seen,
            swept_mark,
            unconfirmed,
            is_asked_first,
            asked,
            ..
        } = self;
        // Read before the guards are looked at.
        let restores_asked = values.restores_asked.load(Ordering::Acquire);
        *swept_mark = values.last_written_mark.load(Ordering::Acquire);
        *is_restore_pending =
            value_slots.drain_guarded(&values.restore_guards, |slot, [bits, turn], _| {
                if bits == SERVER_HAS_BITS {
                    *unconfirmed = UnconfirmedRestore::Values;
                }
                if bits == PLUGIN_OWNED_BITS || bits == SERVER_HAS_BITS {
                    asked[slot] = 0;
                    if unsent[slot].take().is_some() {
                        unsent_slots.retain(|&other| other != slot);
                    }
                    return;
                }
                if *is_asked_first {
                    asked[slot] = turn;
                    return;
                }
                // The writer stores what a `Normalized` holds, so nothing is changed here.
                let value = Normalized::clamped(f64::from_bits(bits));
                if unsent[slot].replace((value, turn)).is_none()
                    && unsent_slots.len() < unsent.len()
                {
                    unsent_slots.push(slot);
                }
            });
        // What the plugin has something newer than is not sent: a restored state, or values the
        // plugin changed. Not while a restore is unanswered: what the table says meanwhile may be
        // undone by the state.
        if *is_restore_pending {
            return;
        }
        let turn_table = &values.turns.turn_table;
        if *restores_seen != restores_asked {
            *restores_seen = restores_asked;
            // What was pushed and is newer than what the plugin has now.
            for (slot, pushed) in pushed_values.iter().enumerate() {
                let Some((value, turn)) = *pushed else {
                    continue;
                };
                if turn_table.is_newer(slot, turn)
                    && unsent[slot].is_none_or(|(_, unsent)| unsent < turn)
                    && unsent[slot].replace((value, turn)).is_none()
                    && unsent_slots.len() < unsent.len()
                {
                    unsent_slots.push(slot);
                }
            }
        }
        unsent_slots.retain(|&slot| {
            let is_current = unsent[slot].is_some_and(|(_, turn)| turn >= turn_table.turn_of(slot));
            if !is_current {
                unsent[slot] = None;
            }
            is_current
        });
    }

    /// The parameters, in order.
    pub(crate) fn ids(&self) -> impl Iterator<Item = ParamId> + '_ {
        self.ids.iter().copied()
    }

    /// The turn of a new act, for a block's pushed changes.
    pub(crate) fn draw(&self) -> u64 {
        self.values.draw()
    }

    /// The block of `turn` carries a pushed change of `id` to `value`. Nothing here locks.
    pub(crate) fn mark_pushed(&mut self, id: ParamId, value: Normalized, turn: u64) {
        if let Ok(slot) = self.ids.binary_search(&id) {
            self.pushed_writers[slot].push(value.get().to_bits(), turn);
            self.pushed_values[slot] = Some((value, turn));
        }
    }

    /// The block of `turn` did not run: the values it pushed are lost. Nothing here locks.
    pub(crate) fn take_back_pushed(&mut self, turn: u64) {
        for (writer, pushed) in self.pushed_writers.iter_mut().zip(&mut self.pushed_values) {
            writer.take_back(turn);
            if pushed.is_some_and(|(_, last)| last == turn) {
                *pushed = None;
            }
        }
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

    /// The first `count` values that wait, each with its turn.
    pub(crate) fn first_unsent(
        &self,
        count: usize,
    ) -> impl Iterator<Item = (ParamId, Normalized, u64)> + '_ {
        self.unsent_slots.iter().take(count).filter_map(|&slot| {
            let (value, turn) = self.unsent[slot]?;
            Some((self.ids[slot], value, turn))
        })
    }

    /// The mark of a request with `count` values: it says all given so far only when the request
    /// carries all that waits.
    pub(crate) fn mark_of_request(&self, count: usize) -> u64 {
        match !self.is_restore_pending && count >= self.unsent_slots.len() {
            true => self.swept_mark,
            false => self.sent_mark,
        }
    }

    /// A request carried the first `count`.
    pub(crate) fn mark_sent(&mut self, count: usize) {
        if self.unconfirmed == UnconfirmedRestore::Values {
            self.unconfirmed = UnconfirmedRestore::ValuesAsked;
        }
        self.sent_mark = self.mark_of_request(count);
        let count = count.min(self.unsent_slots.len());
        for slot in self.unsent_slots.drain(..count) {
            self.unsent[slot] = None;
        }
    }

    /// Whether the server has values of a restored state that the plugin may not have taken.
    pub(crate) fn has_server_values(&self) -> bool {
        self.unconfirmed != UnconfirmedRestore::Nothing
    }

    /// The server says the plugin has taken every value.
    pub(crate) fn confirm_server_values(&mut self) {
        if self.unconfirmed == UnconfirmedRestore::ValuesAsked {
            self.unconfirmed = UnconfirmedRestore::Nothing;
        }
    }
}

#[cfg(test)]
mod tests;
