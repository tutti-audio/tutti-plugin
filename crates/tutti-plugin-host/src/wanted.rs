//! The wanted side of the parameter values: what the app set, the carrier that takes it to the processor, and how far
//! the processor has got.
//!
//! A value is carried as a level, latest per parameter: [`seq_slots`] with one slot per parameter, in id order. The
//! slot keeps the newest value; a value written over before the processor read it is never sent. The processor publishes
//! the carrier's generation once the plugin has taken everything up to it, and a value is unapplied until then.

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
    carrier: SeqSlotsWriter<f64>,
    /// The generation up to which the plugin has taken every value.
    applied: Gauge<Generation>,
}

/// The two ends of an activation's values: `params` is in slot order.
pub(crate) fn channel(params: Box<[Listed]>) -> (Wanted, Reader) {
    let (carrier, slots) = seq_slots::<f64>(params.len());
    let (applied_writer, applied) = gauge(carrier.written());
    let reader = Reader::new(slots, applied_writer, params.len());
    let wanted = Wanted {
        set: vec![None; params.len()].into_boxed_slice(),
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
        self.carrier.write(slot, value.get());
        self.set[slot] = Some((value, self.carrier.written()));
    }

    /// The value set in `slot` that the plugin has not yet taken.
    pub(crate) fn unapplied_in(&self, slot: usize) -> Option<Normalized> {
        let (value, at) = self.set[slot]?;
        (!self.applied.get().has_reached(at)).then_some(value)
    }

    /// The slots whose value the plugin has not yet taken.
    pub(crate) fn waiting_slots(&self) -> Vec<usize> {
        (0..self.params.len())
            .filter(|&slot| self.unapplied_in(slot).is_some())
            .collect()
    }

    /// Every value the plugin has not yet taken, in id order.
    pub(crate) fn unapplied(&self) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.params
            .iter()
            .enumerate()
            .filter_map(|(slot, p)| Some((p.id, self.unapplied_in(slot)?)))
    }
}
