//! The main thread's side of the parameter values: what the app set, the slots that take it to the processor, and how
//! far the plugin has got.
//!
//! A value is sent as a level, latest per parameter: [`seq_slots`] with one slot per parameter, in id order. The
//! slot keeps the newest value; a value written over before the processor read it is never sent. The processor publishes
//! the slots' generation once the plugin has taken everything up to it, and a value is pending until then.
//!
//! The same slots carry the values a plugin's controller reports after it changed them
//! ([`sync`](ParamSender::sync)): the processor learns what its parameters have, and gives the plugin none of them.

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId};
use tutti_rt_metrics::{Gauge, gauge};
use tutti_rt_seqlock::{Generation, SeqSlotsWriter, seq_slots};
use tutti_units::Normalized;

use crate::param_receiver::ParamReceiver;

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
    /// What the controller answered in each slot after it was [told](ParamSender::told) a value that the processor
    /// gets from the caller.
    told: Box<[Option<Normalized>]>,
}

/// One slot of the carrier: the bits of a normalized value, and 1 when it is only [synced](ParamSender::sync).
pub(crate) type ParamWord = [u64; 2];

/// The two ends of an activation's values: `params` is in slot order.
pub(crate) fn channel(params: Box<[Param]>) -> (ParamSender, ParamReceiver) {
    let (carrier, slots) = seq_slots::<ParamWord>(params.len());
    let (applied_writer, applied) = gauge(carrier.written());
    let receiver = ParamReceiver::new(slots, applied_writer, params.len());
    let sender = ParamSender {
        set: vec![None; params.len()].into_boxed_slice(),
        told: vec![None; params.len()].into_boxed_slice(),
        synced: carrier.written(),
        params,
        carrier,
        applied,
    };
    (sender, receiver)
}

impl ParamSender {
    /// The slot of the parameter `id`, and what the plugin declared of it.
    pub(crate) fn find(&self, call: &str, id: ParamId) -> Result<(usize, Param), Error> {
        self.params
            .binary_search_by_key(&id, |p| p.id)
            .map(|slot| (slot, self.params[slot]))
            .map_err(|_| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("{call}: the plugin has no parameter {}", id.get()),
                )
            })
    }

    /// The slot of the parameter `id`, when the plugin declared it.
    pub(crate) fn slot(&self, id: ParamId) -> Option<usize> {
        self.params.binary_search_by_key(&id, |p| p.id).ok()
    }

    /// Sets `value` in `slot`, and sends it.
    pub(crate) fn store(&mut self, slot: usize, value: Normalized) {
        self.carrier.write(slot, [value.get().to_bits(), 0]);
        self.set[slot] = Some((value, self.carrier.written()));
        self.told[slot] = None;
    }

    /// Records that the controller, told a value the carrier is not to take, answers `value` in `slot`.
    pub(crate) fn told(&mut self, slot: usize, value: Normalized) {
        self.told[slot] = Some(value);
    }

    /// Whether `value` of the controller in `slot` is only what it was [told](Self::told): the controller changed
    /// nothing, so the processor is owed nothing of it.
    pub(crate) fn is_told(&self, slot: usize, value: Normalized) -> bool {
        self.told[slot] == Some(value)
    }

    /// Ends the epoch: nothing set or [synced](Self::sync) before reaches a block or flush that starts after this, and
    /// no value is waiting. Returns the values the plugin had not taken, as `(slot, value)`, for a caller that
    /// [sets](Self::store) them again.
    pub(crate) fn new_epoch(&mut self) -> Vec<(usize, Normalized)> {
        let waiting = (0..self.params.len())
            .filter_map(|slot| Some((slot, self.pending_in(slot)?)))
            .collect();
        self.carrier.new_epoch();
        self.set.fill(None);
        self.told.fill(None);
        waiting
    }

    /// Tells the processor that the parameter in `slot` has `value`, which the plugin is not to be given. The slot has
    /// no value [waiting](Self::pending_in), which this would replace.
    pub(crate) fn sync(&mut self, slot: usize, value: Normalized) {
        self.carrier.write(slot, [value.get().to_bits(), 1]);
        self.synced = self.carrier.written();
    }

    /// Whether a processor that had swept the carrier up to `seen` had every value [set](Self::store) in `slot` and
    /// every value [synced](Self::sync): what it says of the parameter is then not older than what this side has.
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
