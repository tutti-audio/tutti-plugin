//! The processor's side of the parameter values: what the carrier brought and the plugin has not yet taken.
//!
//! A format sends what [`waiting`](Reader::waiting) gives at the start of the next block and says how many the plugin
//! took with [`delivered`](Reader::delivered). A block the plugin did not take keeps them for the one after. Nothing
//! here allocates: every list is sized at activation.

use tutti_rt_metrics::GaugeWriter;
use tutti_rt_seqlock::{Generation, SeqSlotsReader};
use tutti_units::Normalized;

pub(crate) struct Reader {
    carrier: SeqSlotsReader<f64>,
    applied: GaugeWriter<Generation>,
    due: Due,
}

/// The values taken from the carrier and not yet given to the plugin, the latest per slot.
struct Due {
    values: Box<[Option<Normalized>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than `values`, which is the room
    /// it was allocated with.
    order: Vec<usize>,
}

impl Due {
    fn put(&mut self, slot: usize, value: Normalized) {
        if self.values[slot].replace(value).is_none() && self.order.len() < self.values.len() {
            self.order.push(slot);
        }
    }
}

impl Reader {
    pub(crate) fn new(
        carrier: SeqSlotsReader<f64>,
        applied: GaugeWriter<Generation>,
        slots: usize,
    ) -> Reader {
        Reader {
            carrier,
            applied,
            due: Due {
                values: vec![None; slots].into_boxed_slice(),
                order: Vec::with_capacity(slots),
            },
        }
    }

    /// Takes what was written since the last block.
    pub(crate) fn sweep(&mut self) {
        let due = &mut self.due;
        self.carrier.drain(|slot, value, _| {
            // The writer stores what a `Normalized` holds, so nothing is changed here.
            due.put(slot, Normalized::clamped(value));
        });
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
