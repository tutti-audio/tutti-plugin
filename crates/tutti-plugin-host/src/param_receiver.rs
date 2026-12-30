//! The processor's side of the parameter values: what the carrier brought and the plugin has not
//! yet taken.
//!
//! A format sends what [`waiting`](ParamReceiver::waiting) gives at the start of the next block, or
//! in a flush, and says how many the plugin took with [`delivered`](ParamReceiver::delivered). A
//! block or flush the plugin did not take keeps them for the one after. Nothing here allocates:
//! every list is sized at activation.

use tutti_rt_metrics::GaugeWriter;
use tutti_rt_seqlock::{Epoch, Generation, SeqSlotsReader, WriteGuards};
use tutti_units::Normalized;

use crate::param_sender::{ParamWord, SET_AT_THE_CALL, TO_GIVE};

pub(crate) struct ParamReceiver {
    carrier: SeqSlotsReader<ParamWord>,
    applied: GaugeWriter<Generation>,
    pending: Pending,
    /// In force while the main thread loads a state or a preset, which may replace every value
    /// here.
    loads: WriteGuards,
    /// A load was running at the last [`sweep`](ParamReceiver::sweep): nothing is
    /// [waiting](ParamReceiver::waiting) for a block until one finds it over.
    loading: bool,
}

/// The values taken from the carrier and not yet given to the plugin, the latest per slot.
struct Pending {
    values: Box<[Option<Normalized>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than `values`,
    /// which is the room it was allocated with.
    order: Vec<usize>,
    /// The carrier's epoch the values were set in.
    epoch: Epoch,
}

impl Pending {
    /// Forgets the values of an earlier epoch than `epoch`, which a restored state has replaced.
    fn enter(&mut self, epoch: Epoch) {
        if epoch != self.epoch {
            for slot in self.order.drain(..) {
                self.values[slot] = None;
            }
            self.epoch = epoch;
        }
    }

    fn remove(&mut self, slot: usize) {
        if self.values[slot].take().is_some() {
            self.order.retain(|&other| other != slot);
        }
    }

    fn put(&mut self, slot: usize, value: Normalized) {
        if self.values[slot].replace(value).is_none() && self.order.len() < self.values.len() {
            self.order.push(slot);
        }
    }
}

impl ParamReceiver {
    pub(crate) fn new(
        carrier: SeqSlotsReader<ParamWord>,
        applied: GaugeWriter<Generation>,
        loads: WriteGuards,
        slots: usize,
    ) -> ParamReceiver {
        let epoch = carrier.epoch();
        ParamReceiver {
            carrier,
            applied,
            loads,
            loading: false,
            pending: Pending {
                epoch,
                values: vec![None; slots].into_boxed_slice(),
                order: Vec::with_capacity(slots),
            },
        }
    }

    /// Takes what was written since the last block. A value the plugin is not to be given goes to
    /// `synced`.
    pub(crate) fn sweep(&mut self, mut synced: impl FnMut(usize, Normalized)) {
        self.drain(|_, slot, value, _| synced(slot, value));
    }

    /// [`sweep`](Self::sweep) for a plugin that has every synced value already: an older one that
    /// waits is dropped. Returns whether the app
    /// [set](crate::param_sender::ParamSender::set_at_the_call) one of them.
    pub(crate) fn sweep_applied(&mut self) -> bool {
        let mut set = false;
        self.drain(|pending, slot, _, what| {
            pending.remove(slot);
            set |= what == SET_AT_THE_CALL;
        });
        set
    }

    fn drain(&mut self, mut synced: impl FnMut(&mut Pending, usize, Normalized, u64)) {
        let pending = &mut self.pending;
        self.loading = self
            .carrier
            .drain_guarded(&self.loads, |slot, [bits, what], epoch| {
                pending.enter(epoch);
                // The writer stores what a `Normalized` holds, so nothing is changed here.
                let value = Normalized::clamped(f64::from_bits(bits));
                if what == TO_GIVE {
                    pending.put(slot, value);
                } else {
                    synced(pending, slot, value, what);
                }
            });
        // With nothing written since the epoch ended, the drain yields nothing that says so.
        pending.enter(self.carrier.epoch());
    }

    /// Takes a value given on the audio side, over those swept so far and in the carrier's epoch.
    pub(crate) fn put(&mut self, slot: usize, value: Normalized) {
        self.pending.enter(self.carrier.epoch());
        self.pending.put(slot, value);
    }

    /// Whether any value still waits for a block.
    pub(crate) fn any_waiting(&self) -> bool {
        !self.pending.order.is_empty()
    }

    /// How far the carrier has been swept.
    pub(crate) fn swept(&self) -> Generation {
        self.carrier.swept()
    }

    /// Whether a value of `slot` still waits for a block.
    pub(crate) fn is_waiting(&self, slot: usize) -> bool {
        self.pending.values[slot].is_some()
    }

    /// The first `most` values the plugin is to be given now, as `(slot, value)`: none while a load
    /// runs.
    pub(crate) fn waiting(&self, most: usize) -> impl Iterator<Item = (usize, Normalized)> + '_ {
        let most = if self.loading { 0 } else { most };
        self.pending
            .order
            .iter()
            .take(most)
            .filter_map(|&slot| Some((slot, self.pending.values[slot]?)))
    }

    /// Every value the plugin has not taken, as `(slot, value)` in slot order.
    pub(crate) fn untaken(&self) -> impl Iterator<Item = (usize, Normalized)> + '_ {
        let values = self.pending.values.iter().enumerate();
        values.filter_map(|(slot, value)| Some((slot, (*value)?)))
    }

    /// The plugin took the first `count` of what was waiting, and pushed changes of the slots
    /// `pushed`, which are newer than a value of theirs that found no room: it is not given. With
    /// nothing left, everything the carrier was swept up to is applied.
    pub(crate) fn delivered(&mut self, count: usize, pushed: impl Iterator<Item = usize>) {
        let count = count.min(self.pending.order.len());
        for slot in self.pending.order.drain(..count) {
            self.pending.values[slot] = None;
        }
        let mut replaced = false;
        for slot in pushed {
            replaced |= self.pending.values[slot].take().is_some();
        }
        // In one pass: there may be many of both.
        if replaced {
            let values = &self.pending.values;
            self.pending.order.retain(|&slot| values[slot].is_some());
        }
        if self.pending.order.is_empty() {
            self.applied.set(self.carrier.swept());
        }
    }
}
