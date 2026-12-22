//! The wanted side of the parameter values: what the app set, the carrier that takes it to the processor, and how far
//! the processor has got.
//!
//! A value is carried as a level, latest per parameter: [`seq_slots`] with one slot per parameter, in id order. The
//! slot keeps the newest value; a value written over before the processor read it is never sent. The processor publishes
//! the carrier's generation once the plugin has taken everything up to it, and a value is unapplied until then.
//!
//! The same slots carry the values a plugin's controller reports after it changed them
//! ([`know`](Wanted::know)): the processor learns what its parameters have, and gives the plugin none of them.

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId};
use tutti_rt_metrics::{Gauge, gauge};
use tutti_rt_seqlock::{Generation, SeqSlotsWriter, seq_slots};
use tutti_units::Normalized;

use crate::reader::Reader;

/// What the main thread knows of one parameter of the activation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Listed {
    pub(crate) id: ParamId,
    pub(crate) flags: ParamFlags,
}

/// Puts a format's parameter table in slot order: by id, the first of two entries with one id.
pub(crate) fn slot_order<T>(mut table: Vec<T>, id: impl Fn(&T) -> ParamId) -> Box<[T]> {
    table.sort_by_key(&id);
    table.dedup_by_key(|entry| id(entry));
    table.into_boxed_slice()
}

/// The parameters of an activation and the values the app wants them to have.
pub(crate) struct Wanted {
    /// In slot order, which is id order.
    params: Box<[Listed]>,
    /// The last value set in each slot, with the carrier's generation that includes it.
    set: Box<[Option<(Normalized, Generation)>]>,
    carrier: SeqSlotsWriter<Carried>,
    /// The generation up to which the plugin has taken every value.
    applied: Gauge<Generation>,
    /// The carrier's generation that includes every value last [known](Wanted::know).
    #[cfg_attr(
        not(feature = "vst3"),
        expect(dead_code, reason = "only VST 3 reads it")
    )]
    known: Generation,
}

/// One slot of the carrier: the bits of a normalized value, and 1 when it is only [known](Wanted::know).
pub(crate) type Carried = [u64; 2];

/// The two ends of an activation's values: `params` is in slot order.
pub(crate) fn channel(params: Box<[Listed]>) -> (Wanted, Reader) {
    let (carrier, slots) = seq_slots::<Carried>(params.len());
    let (applied_writer, applied) = gauge(carrier.written());
    let reader = Reader::new(slots, applied_writer, params.len());
    let wanted = Wanted {
        set: vec![None; params.len()].into_boxed_slice(),
        known: carrier.written(),
        params,
        carrier,
        applied,
    };
    (wanted, reader)
}

impl Wanted {
    /// The slot of the parameter `id`, and what is known of it.
    pub(crate) fn find(&self, call: &str, id: ParamId) -> Result<(usize, Listed), Error> {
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

    /// Wants `value` in `slot`, and sends it.
    pub(crate) fn store(&mut self, slot: usize, value: Normalized) {
        self.carrier.write(slot, [value.get().to_bits(), 0]);
        self.set[slot] = Some((value, self.carrier.written()));
    }

    /// Ends the epoch: nothing set or [known](Self::know) before reaches a block or flush that starts after this, and
    /// no value is waiting. Returns the values the plugin had not taken, as `(slot, value)`, for a caller that
    /// [wants](Self::store) them again.
    pub(crate) fn new_epoch(&mut self) -> Vec<(usize, Normalized)> {
        let waiting = (0..self.params.len())
            .filter_map(|slot| Some((slot, self.unapplied_in(slot)?)))
            .collect();
        self.carrier.new_epoch();
        self.set.fill(None);
        waiting
    }

    /// Tells the processor that the parameter in `slot` has `value`, which the plugin is not to be given. The slot has
    /// no value [waiting](Self::unapplied_in), which this would replace.
    #[cfg(feature = "vst3")]
    pub(crate) fn know(&mut self, slot: usize, value: Normalized) {
        self.carrier.write(slot, [value.get().to_bits(), 1]);
        self.known = self.carrier.written();
    }

    /// Whether a processor that had swept the carrier up to `seen` had every value [set](Self::store) in `slot` and
    /// every value [known](Self::know): what it says of the parameter is then not older than what this side knows.
    #[cfg(feature = "vst3")]
    pub(crate) fn seen_by(&self, slot: usize, seen: Generation) -> bool {
        seen.has_reached(self.known) && self.set[slot].is_none_or(|(_, at)| seen.has_reached(at))
    }

    /// What is known of the parameter in `slot`.
    #[cfg(feature = "vst3")]
    pub(crate) fn listed(&self, slot: usize) -> Listed {
        self.params[slot]
    }

    /// The value set in `slot` that the plugin has not yet taken.
    pub(crate) fn unapplied_in(&self, slot: usize) -> Option<Normalized> {
        let (value, at) = self.set[slot]?;
        (!self.applied.get().has_reached(at)).then_some(value)
    }

    /// How many slots there are.
    #[cfg(feature = "vst3")]
    pub(crate) fn len(&self) -> usize {
        self.params.len()
    }

    /// Every value the plugin has not yet taken, in id order.
    pub(crate) fn unapplied(&self) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.params
            .iter()
            .enumerate()
            .filter_map(|(slot, p)| Some((p.id, self.unapplied_in(slot)?)))
    }
}
