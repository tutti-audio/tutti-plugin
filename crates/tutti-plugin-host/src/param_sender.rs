//! The main thread's side of the parameter values: what the app set, the slots that take it to the
//! processor, and how far the plugin has got.
//!
//! A value is sent as a level, latest per parameter: [`seq_slots`] with one slot per parameter, in
//! id order. The slot keeps the newest value; a value written over before the processor read it is
//! never sent. The processor publishes the slots' generation once the plugin has taken everything
//! up to it, and a value is pending until then.
//!
//! The same slots carry the values a plugin's controller reports after it changed them
//! ([`sync`](ParamSender::sync)): the processor learns what its parameters have, and gives the
//! plugin none of them.

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId};
use tutti_rt_metrics::{Gauge, gauge};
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

/// The parameters of an activation and the values set to them.
pub(crate) struct ParamSender {
    /// In slot order, which is id order.
    params: Box<[Param]>,
    /// The last value set in each slot, with the carrier's generation that includes it.
    set: Box<[Option<(Normalized, Generation)>]>,
    carrier: SeqSlotsWriter<ParamWord>,
    /// The generation up to which the plugin has taken every value.
    applied: Gauge<Generation>,
    /// The carrier's generation that includes every value last [synced](ParamSender::sync).
    synced: Generation,
    /// What the controller answered in each slot after it was [told](ParamSender::told) a value
    /// that the processor gets from the caller.
    told: Box<[Option<Normalized>]>,
    /// Shared with the processor, which takes no value while a guard is in force.
    loads: WriteGuards,
}

/// One slot of the carrier: the bits of a normalized value, and what the value is to the plugin,
/// [`TO_GIVE`], [`SYNCED`] or [`SET_AT_THE_CALL`].
pub(crate) type ParamWord = [u64; 2];

/// The plugin is to be given the value: [`ParamSender::store`].
pub(crate) const TO_GIVE: u64 = 0;
/// The value is the plugin's own: [`ParamSender::sync`].
pub(crate) const SYNCED: u64 = 1;
/// The app set the value, and the plugin has it already: [`ParamSender::set_at_the_call`].
pub(crate) const SET_AT_THE_CALL: u64 = 2;

/// The two ends of an activation's values: `params` is in slot order.
pub(crate) fn channel(params: Box<[Param]>) -> (ParamSender, ParamReceiver) {
    let (carrier, slots) = seq_slots::<ParamWord>(params.len());
    let (applied_writer, applied) = gauge(carrier.written());
    let loads = WriteGuards::default();
    let receiver = ParamReceiver::new(slots, applied_writer, loads.clone(), params.len());
    let sender = ParamSender {
        set: vec![None; params.len()].into_boxed_slice(),
        told: vec![None; params.len()].into_boxed_slice(),
        synced: carrier.written(),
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
        self.carrier.write(slot, [value.get().to_bits(), TO_GIVE]);
        self.set[slot] = Some((value, self.carrier.written()));
        self.told[slot] = None;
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

    /// Keeps every value from the plugin until the guard is dropped, for the length of a load. A
    /// load that replaces the values [ends the epoch](Self::new_epoch) before the drop; one that
    /// fails only drops, and nothing is lost.
    pub(crate) fn loading(&self) -> WriteGuard {
        self.loads.begin()
    }

    /// Ends the epoch: nothing set or [synced](Self::sync) before, here or by the processor,
    /// reaches a block or flush that starts after this, and no value is waiting.
    pub(crate) fn new_epoch(&mut self) {
        self.carrier.new_epoch();
        self.set.fill(None);
        self.told.fill(None);
    }

    /// Tells the processor that the parameter in `slot` has `value`, which the plugin is not to be
    /// given. The slot has no value [waiting](Self::pending_in), which this would replace.
    pub(crate) fn sync(&mut self, slot: usize, value: Normalized) {
        self.tell(slot, value, SYNCED);
    }

    /// Like [`sync`](Self::sync), for a value the app set and the plugin took at the call: a block
    /// is still to run, which plays it.
    pub(crate) fn set_at_the_call(&mut self, slot: usize, value: Normalized) {
        self.tell(slot, value, SET_AT_THE_CALL);
    }

    fn tell(&mut self, slot: usize, value: Normalized, what: u64) {
        self.carrier.write(slot, [value.get().to_bits(), what]);
        self.synced = self.carrier.written();
    }

    /// Whether a processor that had swept the carrier up to `seen` had every value
    /// [set](Self::store) in `slot` and every value [synced](Self::sync): what it says of the
    /// parameter is then not older than what this side has.
    pub(crate) fn is_current(&self, slot: usize, seen: Generation) -> bool {
        seen.has_reached(self.synced) && self.set[slot].is_none_or(|(_, at)| seen.has_reached(at))
    }

    /// The parameter in `slot`.
    pub(crate) fn param(&self, slot: usize) -> Param {
        self.params[slot]
    }

    /// The value set in `slot` that the plugin has not yet taken.
    pub(crate) fn pending_in(&self, slot: usize) -> Option<Normalized> {
        let (value, at) = self.set[slot]?;
        (!self.applied.get().has_reached(at)).then_some(value)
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
