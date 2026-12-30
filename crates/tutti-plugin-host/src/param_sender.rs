//! The main thread's side of the parameter values: what the app set, the slots that take it to the
//! processor, and how far the plugin has got.
//!
//! A value is sent as a level, latest per parameter: [`seq_slots`] with one slot per parameter, in
//! id order. The slot keeps the newest value; a value written over before the processor read it is
//! never sent. Each value has the turn of the act that gave it, and is pending while that is newer
//! than what the [`Applied`] table has of its parameter.
//!
//! The same slots carry the values a plugin's controller reports after it changed them
//! ([`sync`](ParamSender::sync)): the processor learns what its parameters have, and gives the
//! plugin none of them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tutti_plugin_types::applied::{Applied, Blocks};
use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId};
use tutti_rt_seqlock::{Generation, SeqSlotsWriter, WriteGuard, WriteGuards, seq_slots};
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
    set: Box<[Option<Set>]>,
    carrier: SeqSlotsWriter<ParamWord>,
    /// What each parameter's value in the plugin comes from.
    applied: Applied,
    /// The processor's blocks.
    blocks: Arc<Blocks>,
    /// A load went on while a block ran, which is not yet reported.
    is_block_late: bool,
    /// The carrier's generation that includes every value last [synced](ParamSender::sync).
    synced: Generation,
    /// What the controller answered in each slot after it was [told](ParamSender::told) a value
    /// that the processor gets from the caller.
    told: Box<[Option<Normalized>]>,
    /// Shared with the processor, which takes no value while a guard is in force.
    loads: WriteGuards,
}

/// The value last set for a parameter.
#[derive(Debug, Clone, Copy)]
struct Set {
    value: Normalized,
    /// The turn of the act that set it.
    turn: u64,
    /// The carrier's generation that includes it.
    at: Generation,
}

/// One slot of the carrier: the bits of a normalized value, its turn, and what the value is to the
/// plugin, [`TO_GIVE`], [`SYNCED`] or [`SET_AT_THE_CALL`].
pub(crate) type ParamWord = [u64; 3];

/// The plugin is to be given the value: [`ParamSender::store`].
pub(crate) const TO_GIVE: u64 = 0;
/// The value is the plugin's own: [`ParamSender::sync`].
pub(crate) const SYNCED: u64 = 1;
/// The app set the value, and the plugin has it already: [`ParamSender::set_at_the_call`].
pub(crate) const SET_AT_THE_CALL: u64 = 2;

/// The two ends of an activation's values: `params` is in slot order.
pub(crate) fn channel(params: Box<[Param]>) -> (ParamSender, ParamReceiver) {
    let (carrier, slots) = seq_slots::<ParamWord>(params.len());
    let applied = Applied::new(params.len());
    let loads = WriteGuards::default();
    let receiver = ParamReceiver::new(slots, applied.clone(), loads.clone(), params.len());
    let sender = ParamSender {
        set: vec![None; params.len()].into_boxed_slice(),
        told: vec![None; params.len()].into_boxed_slice(),
        synced: carrier.written(),
        blocks: Arc::default(),
        is_block_late: false,
        params,
        carrier,
        applied,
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
        let turn = self.applied.draw();
        self.store_at(slot, value, turn);
    }

    /// [`store`](Self::store) for a value whose turn was drawn before this call.
    pub(crate) fn store_at(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.carrier
            .write(slot, [value.get().to_bits(), turn, TO_GIVE]);
        self.set[slot] = Some(Set {
            value,
            turn,
            at: self.carrier.written(),
        });
        self.told[slot] = None;
    }

    /// A value the plugin's user gave in its window, which the processor has yet to give the
    /// plugin: it replaces what was set before, and is pending itself until then.
    pub(crate) fn store_edit(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.applied.advance(slot, turn.saturating_sub(1));
        self.store_at(slot, value, turn);
    }

    /// The turn of the value set in `slot`, or 0.
    pub(crate) fn turn_set(&self, slot: usize) -> u64 {
        self.set[slot].map_or(0, |set| set.turn)
    }

    /// The table this activation's values are ordered by.
    pub(crate) fn applied(&self) -> &Applied {
        &self.applied
    }

    /// What counts the processor's blocks.
    pub(crate) fn blocks(&self) -> Arc<Blocks> {
        Arc::clone(&self.blocks)
    }

    /// Takes `applied` as the table, which a server shares with its client. Only before the
    /// processor has run.
    pub(crate) fn share(&mut self, applied: &Applied) {
        self.applied = applied.clone();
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

    /// Keeps every value from the plugin until the guard is dropped, for the length of a load,
    /// after waiting for the block that runs, which may have values from before. A load that
    /// replaces the values starts a [new epoch](Self::new_epoch) before the drop; one that fails
    /// only drops, and nothing is lost.
    pub(crate) fn loading(&mut self) -> WriteGuard {
        let guard = self.loads.begin();
        let start = Instant::now();
        let has_ended = self.blocks.wait_for_running(|| {
            std::thread::sleep(Duration::from_micros(50));
            start.elapsed() < BLOCK_WAIT
        });
        self.is_block_late |= !has_ended;
        guard
    }

    /// Whether a load went on while a block ran, and that block has ended since: the plugin may
    /// then have a value from before the load. Answers so once.
    pub(crate) fn take_late_block(&mut self) -> bool {
        let is_over = self.is_block_late && self.blocks.wait_for_running(|| false);
        self.is_block_late &= !is_over;
        is_over
    }

    /// Ends the epoch: nothing set or [synced](Self::sync) before, here or by the processor,
    /// reaches a block or flush that starts after this, and no value is waiting.
    pub(crate) fn new_epoch(&mut self) {
        self.carrier.new_epoch();
        self.set.fill(None);
        self.told.fill(None);
    }

    /// Tells the processor that the parameter in `slot` has `value`, which the plugin is not to be
    /// given: the plugin's own value, which replaces what was set before.
    pub(crate) fn sync(&mut self, slot: usize, value: Normalized) {
        let turn = self.applied.draw();
        self.applied.advance(slot, turn);
        self.tell(slot, value, turn, SYNCED);
    }

    /// Like [`sync`](Self::sync), for a value the app set and the plugin took at the call: a block
    /// is still to run, which plays it.
    /// With `applied_as`, the call is the value's one way to the plugin, which now has it as the
    /// act of that turn.
    pub(crate) fn set_at_the_call(
        &mut self,
        slot: usize,
        value: Normalized,
        applied_as: Option<u64>,
    ) {
        if let Some(turn) = applied_as {
            self.applied.advance(slot, turn);
        }
        self.tell(slot, value, applied_as.unwrap_or_default(), SET_AT_THE_CALL);
    }

    fn tell(&mut self, slot: usize, value: Normalized, turn: u64, what: u64) {
        self.carrier
            .write(slot, [value.get().to_bits(), turn, what]);
        self.synced = self.carrier.written();
    }

    /// Whether a processor that had swept the carrier up to `seen` had every value
    /// [set](Self::store) in `slot` and every value [synced](Self::sync): what it says of the
    /// parameter is then not older than what this side has.
    pub(crate) fn is_current(&self, slot: usize, seen: Generation) -> bool {
        seen.has_reached(self.synced) && self.set[slot].is_none_or(|set| seen.has_reached(set.at))
    }

    /// The parameter in `slot`.
    pub(crate) fn param(&self, slot: usize) -> Param {
        self.params[slot]
    }

    /// The value set in `slot` that the plugin has not yet taken.
    pub(crate) fn pending_in(&self, slot: usize) -> Option<Normalized> {
        let set = self.set[slot]?;
        self.applied.is_newer(slot, set.turn).then_some(set.value)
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
}
