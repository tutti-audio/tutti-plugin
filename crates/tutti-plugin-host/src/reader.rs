//! The processor's side of the parameter values: what the carrier brought and the plugin has not yet taken.
//!
//! A format sends what [`waiting`](Reader::waiting) gives at the start of the next block, or in a flush, and says how
//! many the plugin took with [`delivered`](Reader::delivered). A block or flush the plugin did not take keeps them for
//! the one after. Nothing here allocates: every list is sized at activation.

use tutti_rt_metrics::GaugeWriter;
use tutti_rt_seqlock::{Epoch, Generation, SeqSlotsReader};
use tutti_units::Normalized;

use crate::wanted::Carried;

pub(crate) struct Reader {
    carrier: SeqSlotsReader<Carried>,
    applied: GaugeWriter<Generation>,
    due: Due,
}

/// The values taken from the carrier and not yet given to the plugin, the latest per slot.
struct Due {
    values: Box<[Option<Normalized>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than `values`, which is the room
    /// it was allocated with.
    order: Vec<usize>,
    /// The carrier's epoch the values were set in.
    epoch: Epoch,
}

impl Due {
    /// Forgets the values of an earlier epoch than `epoch`, which a restored state has replaced.
    fn enter(&mut self, epoch: Epoch) {
        if epoch != self.epoch {
            for slot in self.order.drain(..) {
                self.values[slot] = None;
            }
            self.epoch = epoch;
        }
    }

    fn put(&mut self, slot: usize, value: Normalized) {
        if self.values[slot].replace(value).is_none() && self.order.len() < self.values.len() {
            self.order.push(slot);
        }
    }
}

impl Reader {
    pub(crate) fn new(
        carrier: SeqSlotsReader<Carried>,
        applied: GaugeWriter<Generation>,
        slots: usize,
    ) -> Reader {
        let epoch = carrier.epoch();
        Reader {
            carrier,
            applied,
            due: Due {
                epoch,
                values: vec![None; slots].into_boxed_slice(),
                order: Vec::with_capacity(slots),
            },
        }
    }

    /// Takes what was written since the last block. A value the plugin is not to be given goes to `known`.
    pub(crate) fn sweep(&mut self, mut known: impl FnMut(usize, Normalized)) {
        let due = &mut self.due;
        self.carrier.drain(|slot, [bits, only_known], epoch| {
            due.enter(epoch);
            // The writer stores what a `Normalized` holds, so nothing is changed here.
            let value = Normalized::clamped(f64::from_bits(bits));
            if only_known == 0 {
                due.put(slot, value);
            } else {
                known(slot, value);
            }
        });
        // With nothing written since the epoch ended, the drain yields nothing that says so.
        due.enter(self.carrier.epoch());
    }

    /// How far the carrier has been swept.
    #[cfg(feature = "vst3")]
    pub(crate) fn swept(&self) -> Generation {
        self.carrier.swept()
    }

    /// Whether a value of `slot` still waits for a block.
    #[cfg(feature = "vst3")]
    pub(crate) fn is_waiting(&self, slot: usize) -> bool {
        self.due.values[slot].is_some()
    }

    /// The first `most` values the plugin has yet to take, as `(slot, value)`.
    pub(crate) fn waiting(&self, most: usize) -> impl Iterator<Item = (usize, Normalized)> + '_ {
        self.due
            .order
            .iter()
            .take(most)
            .filter_map(|&slot| Some((slot, self.due.values[slot]?)))
    }

    /// The plugin took the first `count` of what was waiting. With nothing left, everything the carrier was swept up to
    /// is applied.
    pub(crate) fn delivered(&mut self, count: usize) {
        let count = count.min(self.due.order.len());
        for slot in self.due.order.drain(..count) {
            self.due.values[slot] = None;
        }
        if self.due.order.is_empty() {
            self.applied.set(self.carrier.swept());
        }
    }
}
