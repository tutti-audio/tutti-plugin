//! The main thread's side of the parameter values: what the app set, the slots that take it to the
//! processor, and how far the plugin has got.
//!
//! A value is sent as a level, latest per parameter: [`seq_slots`] with one slot per parameter, in
//! id order. The slot keeps the newest value; a value written over before the processor read it is
//! never sent. Each value has the turn of the act that gave it, and is pending while that is newer
//! than what the [`TurnTable`] has of its parameter.
//!
//! The same slots carry the values a plugin's controller reports after it changed them
//! ([`sync`](ParamSender::sync)): the processor learns what its parameters have, and gives the
//! plugin none of them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tutti_plugin_types::turn_table::{Blocks, TurnTable};
use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId};
use tutti_rt_seqlock::{SeqSlotsWriter, WriteGuard, WriteGuards, seq_slots};
use tutti_units::Normalized;

use crate::param_receiver::ParamReceiver;

/// The error of `call` on a parameter the plugin does not have.
pub(crate) fn not_found(call: &str, id: ParamId) -> Error {
    Error::new(
        ErrorKind::NotFound,
        format!("{call}: the plugin has no parameter {}", id.get()),
    )
}

/// What the main thread has of one parameter of the activation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Param {
    pub(crate) id: ParamId,
    pub(crate) flags: ParamFlags,
}

/// Puts a format's parameter table in slot order: by id, the first of two entries with one id.
pub(crate) fn slot_order<T>(mut table: Vec<T>, id: impl Fn(&T) -> ParamId) -> Box<[T]> {
    table.sort_by_key(&id);
    table.dedup_by_key(|entry| id(entry));
    table.into_boxed_slice()
}

/// How long a load waits for the block that runs before it goes on: a block that a plugin keeps
/// longer may be waiting for the thread that loads.
const BLOCK_WAIT: Duration = Duration::from_secs(2);

/// The parameters of an activation and the values set to them.
pub(crate) struct ParamSender {
    /// In slot order, which is id order.
    params: Box<[Param]>,
    /// The last value set in each slot.
    set: Box<[Option<LastSetValue>]>,
    /// The turn of the last edit of each slot that the plugin had when it was told of, or 0.
    had: Box<[u64]>,
    carrier: SeqSlotsWriter<ValueTurnAndUse>,
    /// What each parameter's value in the plugin comes from.
    turn_table: TurnTable,
    /// The processor's blocks.
    blocks: Arc<Blocks>,
    /// A load went on while a block ran, which is not yet reported.
    late_block: Option<u64>,
    /// The turn of the newest value the controller has in each slot: of what the processor says
    /// it has, the controller takes nothing older.
    controller: Box<[u64]>,
    /// The turn of the last edit of each slot, or 0.
    edited: Box<[u64]>,
    /// The turn of the newest value sent to the plugin in a call in each slot, or 0.
    sent: Box<[u64]>,
    /// What the controller answered in each slot after it was [told](ParamSender::told) a value
    /// that the processor gets from the caller.
    told: Box<[Option<Normalized>]>,
    /// Shared with the processor, which takes no value while a guard is in force.
    loads: WriteGuards,
}

/// The value last set for a parameter.
#[derive(Debug, Clone, Copy)]
struct LastSetValue {
    value: Normalized,
    /// The turn of the act that set it.
    turn: u64,
}

/// One slot of the carrier: the bits of a normalized value, its turn, and what the value is to the
/// plugin, [`TO_GIVE`], [`SYNCED`] or [`SET_AT_THE_CALL`].
pub(crate) type ValueTurnAndUse = [u64; 3];

/// The plugin is to be given the value: [`ParamSender::store`].
pub(crate) const TO_GIVE: u64 = 0;
/// The value is the plugin's own: [`ParamSender::sync`].
pub(crate) const SYNCED: u64 = 1;
/// The app set the value, and the plugin has it already: [`ParamSender::set_at_the_call`].
pub(crate) const SET_AT_THE_CALL: u64 = 2;

/// The two ends of an activation's values: `params` is in slot order.
pub(crate) fn channel(params: Box<[Param]>) -> (ParamSender, ParamReceiver) {
    let (carrier, slots) = seq_slots::<ValueTurnAndUse>(params.len());
    let turn_table = TurnTable::new(params.len());
    let loads = WriteGuards::default();
    let receiver = ParamReceiver::new(slots, turn_table.clone(), loads.clone(), params.len());
    let sender = ParamSender {
        set: vec![None; params.len()].into_boxed_slice(),
        had: vec![0; params.len()].into_boxed_slice(),
        told: vec![None; params.len()].into_boxed_slice(),
        controller: vec![0; params.len()].into_boxed_slice(),
        edited: vec![0; params.len()].into_boxed_slice(),
        sent: vec![0; params.len()].into_boxed_slice(),
        blocks: Arc::default(),
        late_block: None,
        params,
        carrier,
        turn_table,
        loads,
    };
    (sender, receiver)
}

impl ParamSender {
    /// The slot of the parameter `id`, and what the plugin declared of it.
    pub(crate) fn find(&self, call: &str, id: ParamId) -> Result<(usize, Param), Error> {
        self.params
            .binary_search_by_key(&id, |p| p.id)
            .map(|slot| (slot, self.params[slot]))
            .map_err(|_| not_found(call, id))
    }

    /// The slot of the parameter `id`, when the plugin declared it.
    pub(crate) fn slot(&self, id: ParamId) -> Option<usize> {
        self.params.binary_search_by_key(&id, |p| p.id).ok()
    }

    /// The first parameter the plugin declared with `flag`.
    pub(crate) fn flagged(&self, flag: ParamFlags) -> Option<ParamId> {
        self.params
            .iter()
            .find(|p| p.flags.contains(flag))
            .map(|p| p.id)
    }

    /// Sets `value` in `slot`, and sends it.
    pub(crate) fn store(&mut self, slot: usize, value: Normalized) {
        let turn = self.turn_table.draw();
        self.store_at(slot, value, turn);
    }

    /// [`store`](Self::store) for a value whose turn was drawn before this call.
    pub(crate) fn store_at(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.carrier
            .write(slot, [value.get().to_bits(), turn, TO_GIVE]);
        self.set[slot] = Some(LastSetValue { value, turn });
        self.controller_has(slot, turn);
        self.told[slot] = None;
    }

    /// A value the plugin's user gave in its window, which the processor has yet to give the
    /// plugin: it replaces what was set before, and is pending itself until then.
    pub(crate) fn store_edit(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.turn_table.advance(slot, turn.saturating_sub(1));
        self.edited[slot] = turn;
        self.store_at(slot, value, turn);
    }

    /// The turn of the value set in `slot`, or 0.
    pub(crate) fn turn_set(&self, slot: usize) -> u64 {
        self.set[slot].map_or(0, |set| set.turn)
    }

    /// The turn of the last edit of `slot`, or 0.
    pub(crate) fn turn_edited(&self, slot: usize) -> u64 {
        self.edited[slot]
    }

    /// The controller has in `slot` the value of the act of `turn`.
    pub(crate) fn controller_has(&mut self, slot: usize, turn: u64) {
        self.controller[slot] = self.controller[slot].max(turn);
    }

    /// Whether the controller, which has what it has in `slot`, is to take a value the processor
    /// has as the act of `turn`.
    pub(crate) fn is_for_controller(&self, slot: usize, turn: u64) -> bool {
        turn >= self.controller[slot]
    }

    /// The table this activation's values are ordered by.
    pub(crate) fn turn_table(&self) -> &TurnTable {
        &self.turn_table
    }

    /// What counts the processor's blocks.
    pub(crate) fn blocks(&self) -> Arc<Blocks> {
        Arc::clone(&self.blocks)
    }

    /// Takes `turn_table` as the table, which a server shares with its client. Only before the
    /// processor has run.
    pub(crate) fn share(&mut self, turn_table: &TurnTable) {
        // What waits has turns of the table before.
        turn_table.draw_after(&self.turn_table);
        self.turn_table = turn_table.clone();
    }

    /// Records that the controller, told a value the carrier is not to take, answers `value` in
    /// `slot`.
    pub(crate) fn told(&mut self, slot: usize, value: Normalized) {
        self.told[slot] = Some(value);
    }

    /// Whether `value` of the controller in `slot` is only what it was [told](Self::told): the
    /// controller changed nothing, so the processor needs nothing of it.
    pub(crate) fn is_told(&self, slot: usize, value: Normalized) -> bool {
        self.told[slot] == Some(value)
    }

    /// The load of the act of `turn` begins: what was pushed before it is replaced, also in a
    /// block that begins after [`loading`](Self::loading) has stopped waiting. Returns what
    /// [`fail_load`](Self::fail_load) is given.
    pub(crate) fn begin_load(&self, turn: u64) -> u64 {
        self.blocks.begin_load(turn)
    }

    /// The load failed: what was pushed before it stands, save the named changes a block that
    /// began during the load dropped.
    pub(crate) fn fail_load(&self, before: u64) {
        self.blocks.fail_load(before);
    }

    /// Keeps every value from the plugin until the guard is dropped, for the length of a load,
    /// after waiting for the block that runs, which may have values from before. A load that
    /// replaces the values starts a [new epoch](Self::new_epoch) before the drop; one that fails
    /// only drops, and no value of the controller's is lost.
    pub(crate) fn loading(&mut self) -> WriteGuard {
        let guard = self.loads.begin();
        let start = Instant::now();
        let has_ended = self.blocks.wait_for_running(|| {
            std::thread::sleep(Duration::from_micros(50));
            start.elapsed() < BLOCK_WAIT
        });
        if !has_ended {
            // None if it has ended since the wait gave up: what it gave the plugin is before the
            // load's, which replaces it.
            self.late_block = self.blocks.running().or(self.late_block);
        }
        guard
    }

    /// Whether a load went on while a block ran that has not been seen to end.
    pub(crate) fn has_late_block(&self) -> bool {
        self.late_block.is_some()
    }

    /// Whether a load went on while a block ran, and that block has ended since: the plugin may
    /// then have a value from before the load. Answers so once.
    pub(crate) fn take_late_block(&mut self) -> bool {
        let is_over = self
            .late_block
            .is_some_and(|block| self.blocks.has_ended(block));
        if is_over {
            self.late_block = None;
        }
        is_over
    }

    /// The processor may have something older than what the controller has, and playing it: the
    /// controller takes whatever the processor says next.
    pub(crate) fn forget_controller(&mut self) {
        self.controller.fill(0);
    }

    /// Ends the epoch: nothing set or [synced](Self::sync) before, here or by the processor,
    /// reaches a block or flush that starts after this, and no value is waiting.
    pub(crate) fn new_epoch(&mut self) {
        self.carrier.new_epoch();
        self.set.fill(None);
        self.told.fill(None);
    }

    /// The plugin replaced, by the act of `turn`, what `slot` had: an older value set is gone, and
    /// no block or flush gives it.
    pub(crate) fn replace(&mut self, slot: usize, turn: u64) {
        if self.set[slot].is_some_and(|set| set.turn < turn) {
            self.set[slot] = None;
        }
        self.told[slot] = None;
        self.turn_table.advance(slot, turn);
    }

    /// Tells the processor that the parameter in `slot` has `value`, which the plugin is not to be
    /// given: the plugin's own value, which replaces what was set before.
    pub(crate) fn sync(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.turn_table.advance(slot, turn);
        self.controller_has(slot, turn);
        self.tell(slot, value, turn, SYNCED);
    }

    /// [`sync`](Self::sync) for a value the plugin's user gave in its window, the act of `turn`,
    /// which the plugin has already, as an Audio Unit has. One that something newer has replaced
    /// is left.
    pub(crate) fn sync_edit(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.edited[slot] = turn;
        if self.turn_set(slot).max(self.turn_table.turn_of(slot)) > turn {
            return;
        }
        self.turn_table.advance(slot, turn);
        self.had[slot] = turn;
        self.tell(slot, value, turn, SYNCED);
    }

    /// Forgets the edit the plugin had in `slot`: a load under way is to give it another value.
    pub(crate) fn forget_edit(&mut self, slot: usize) {
        self.had[slot] = 0;
    }

    /// The plugin has what the load of `turn` asked for, in place of everything from before it.
    /// An edit it had that is newer, made while it loaded, stands.
    pub(crate) fn mark_load(&mut self, turn: u64) {
        self.controller.fill(turn);
        self.turn_table.replace_all(turn);
        for (slot, &had) in self.had.iter().enumerate() {
            self.turn_table.advance(slot, had);
        }
    }

    /// Like [`sync`](Self::sync), for a value the app set and the plugin took at the call: a block
    /// is still to run, which plays it.
    /// The value is the act of `turn`. With `has_it`, the call is the value's one way to the
    /// plugin, which has it now; without, the next block that runs says so.
    pub(crate) fn set_at_the_call(
        &mut self,
        slot: usize,
        value: Normalized,
        turn: u64,
        has_it: bool,
    ) {
        if has_it {
            self.turn_table.advance(slot, turn);
        }
        self.record_sent_turn(slot, turn);
        self.tell(slot, value, turn, SET_AT_THE_CALL);
    }

    /// A call sends the plugin the value of the act of `turn` in `slot`.
    pub(crate) fn record_sent_turn(&mut self, slot: usize, turn: u64) {
        self.sent[slot] = self.sent[slot].max(turn);
    }

    /// Whether the plugin has been given something newer in `slot` than the last value
    /// [sent to it](Self::record_sent_turn): a push, a load, or what it changed itself.
    pub(crate) fn is_given_newer_than_sent(&self, slot: usize) -> bool {
        self.turn_table.turn_of(slot) > self.sent[slot]
    }

    fn tell(&mut self, slot: usize, value: Normalized, turn: u64, what: u64) {
        self.carrier
            .write(slot, [value.get().to_bits(), turn, what]);
    }

    /// The parameter in `slot`.
    pub(crate) fn param(&self, slot: usize) -> Param {
        self.params[slot]
    }

    /// The value set in `slot` that the plugin has not yet taken.
    pub(crate) fn pending_in(&self, slot: usize) -> Option<Normalized> {
        let set = self.set[slot]?;
        self.turn_table
            .is_newer(slot, set.turn)
            .then_some(set.value)
    }

    /// The parameters' ids, in slot order.
    pub(crate) fn ids(&self) -> Vec<ParamId> {
        self.params.iter().map(|p| p.id).collect()
    }

    /// How many slots there are.
    pub(crate) fn len(&self) -> usize {
        self.params.len()
    }

    /// Every value the plugin has not yet taken, in id order.
    pub(crate) fn pending(&self) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.params
            .iter()
            .enumerate()
            .filter_map(|(slot, p)| Some((p.id, self.pending_in(slot)?)))
    }
}

#[cfg(test)]
mod tests {
    use tutti_plugin_types::turn_table::STEP;

    use super::*;

    fn one_param() -> (ParamSender, ParamReceiver) {
        channel(Box::new([Param {
            id: ParamId::new(0),
            flags: ParamFlags::empty(),
        }]))
    }

    fn given(receiver: &mut ParamReceiver) -> Vec<(usize, Normalized)> {
        receiver.sweep(|_, _| {});
        receiver.waiting(1).collect()
    }

    /// An Audio Unit has a value of its user's when it tells of it. One told while a state loads
    /// is newer than the state, and its report is judged by its own turn.
    #[test]
    fn an_edit_the_plugin_had_while_it_loaded_is_marked_over_the_load() {
        let (mut sender, _receiver) = one_param();
        let load = sender.turn_table().draw();
        sender.sync_edit(0, Normalized::MAX, load + STEP / 2);
        sender.mark_load(load);
        assert_eq!(sender.turn_table().turn_of(0), load + STEP / 2);
        sender.mark_load(load + STEP);
        assert_eq!(sender.turn_table().turn_of(0), load + STEP);
    }

    /// What the unit told of while it loaded, of a parameter the state has a pending value for,
    /// marks nothing: the value is pending until a block has run.
    #[test]
    fn an_edit_of_a_pending_value_marks_nothing_over_the_load() {
        let (mut sender, _receiver) = one_param();
        let load = sender.turn_table().draw();
        sender.sync_edit(0, Normalized::MIN, load + STEP / 2);
        sender.forget_edit(0);
        sender.mark_load(load);
        sender.set_at_the_call(0, Normalized::MAX, load + STEP / 2, false);
        assert_eq!(sender.turn_table().turn_of(0), load);
    }

    /// A plugin server sends an Audio Unit a set value in a call, and a block brings the same
    /// value: that is nothing newer, a later push is.
    #[test]
    fn a_block_of_a_sent_value_gives_nothing_newer() {
        let (mut sender, _receiver) = one_param();
        let set = sender.turn_table().draw();
        sender.record_sent_turn(0, set);
        sender.turn_table().advance(0, set);
        assert!(!sender.is_given_newer_than_sent(0));
        let push = sender.turn_table().draw();
        sender.turn_table().advance(0, push);
        assert!(sender.is_given_newer_than_sent(0));
    }

    /// An edit read late does not take the place of a value set since.
    #[test]
    fn an_edit_older_than_a_set_value_is_left() {
        let (mut sender, mut receiver) = one_param();
        let edited = sender.turn_table().draw();
        sender.store(0, Normalized::MAX);
        sender.sync_edit(0, Normalized::MIN, edited);
        assert_eq!(given(&mut receiver), [(0, Normalized::MAX)]);
    }

    /// A value the main thread gave the plugin that a block is still to play is pending until one
    /// runs: an Audio Unit's, of a restored state.
    #[test]
    fn a_value_given_at_the_call_is_marked_by_the_next_block() {
        let (mut sender, mut receiver) = one_param();
        let turn = sender.turn_table().draw();
        sender.set_at_the_call(0, Normalized::MAX, turn, false);
        receiver.sweep_at_once();
        assert!(sender.turn_table().is_newer(0, turn));
        receiver.delivered(0, std::iter::empty(), 0);
        assert!(!sender.turn_table().is_newer(0, turn));
    }

    #[test]
    fn a_running_load_keeps_every_value_from_the_plugin() {
        let value = Normalized::clamped(0.25);
        let (mut sender, mut receiver) = one_param();
        sender.store(0, value);
        let loading = sender.loading();
        assert_eq!(given(&mut receiver), []);
        assert!(receiver.any_waiting());
        drop(loading);
        assert_eq!(given(&mut receiver), [(0, value)]);

        let loading = sender.loading();
        assert_eq!(given(&mut receiver), []);
        sender.new_epoch();
        drop(loading);
        assert_eq!(given(&mut receiver), []);
        assert!(!receiver.any_waiting());
    }

    /// A block that a load did not wait for has ended, though the next one runs.
    #[test]
    fn a_late_block_is_over_once_it_has_ended() {
        let (mut sender, _receiver) = one_param();
        let blocks = sender.blocks();
        let late = blocks.enter();
        let loading = sender.loading();
        drop(loading);
        assert!(sender.has_late_block());
        assert!(!sender.take_late_block(), "it runs");
        drop(late);
        let _next = blocks.enter();
        assert!(sender.take_late_block());
        assert!(!sender.has_late_block());
    }
}
