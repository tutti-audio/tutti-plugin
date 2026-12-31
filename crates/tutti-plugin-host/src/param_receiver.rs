//! The processor's side of the parameter values: what the carrier brought and the plugin has not
//! yet taken.
//!
//! A format sends what [`waiting`](ParamReceiver::waiting) gives at the start of the next block, or
//! in a flush, and says how many the plugin took with [`delivered`](ParamReceiver::delivered). A
//! block or flush the plugin did not take keeps them for the one after. Nothing here allocates:
//! every list is sized at activation.

use tutti_plugin_types::turn_table::TurnTable;
use tutti_rt_seqlock::{Epoch, SeqSlotsReader, WriteGuards};
use tutti_units::Normalized;

use crate::param_sender::{SET_AT_THE_CALL, TO_GIVE, ValueTurnAndUse};

pub(crate) struct ParamReceiver {
    carrier: SeqSlotsReader<ValueTurnAndUse>,
    /// What each parameter's value in the plugin comes from, which this side advances.
    turn_table: TurnTable,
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
    values: Box<[Option<(Normalized, u64)>]>,
    /// The slots that have a value, oldest first: each at most once, so never longer than `values`,
    /// which is the room it was allocated with.
    order: Vec<usize>,
    /// The turn of the value the main thread gave the plugin at its call in each slot, which the
    /// next block that runs plays; 0 where there is none.
    at_call: Box<[u64]>,
    has_at_call: bool,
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

    /// Keeps `value` for the plugin, unless a newer one waits.
    fn put(&mut self, slot: usize, value: Normalized, turn: u64) {
        if self.values[slot].is_some_and(|(_, waiting)| waiting > turn) {
            return;
        }
        if self.values[slot].replace((value, turn)).is_none()
            && self.order.len() < self.values.len()
        {
            self.order.push(slot);
        }
    }

    /// Drops the values the plugin has something newer than.
    fn retain_current(&mut self, turn_table: &TurnTable) {
        let values = &mut self.values;
        self.order.retain(|&slot| {
            let is_current = values[slot].is_some_and(|(_, turn)| turn >= turn_table.turn_of(slot));
            if !is_current {
                values[slot] = None;
            }
            is_current
        });
    }
}

impl ParamReceiver {
    pub(crate) fn new(
        carrier: SeqSlotsReader<ValueTurnAndUse>,
        turn_table: TurnTable,
        loads: WriteGuards,
        slots: usize,
    ) -> ParamReceiver {
        let epoch = carrier.epoch();
        ParamReceiver {
            carrier,
            turn_table,
            loads,
            loading: false,
            pending: Pending {
                epoch,
                values: vec![None; slots].into_boxed_slice(),
                order: Vec::with_capacity(slots),
                at_call: vec![0; slots].into_boxed_slice(),
                has_at_call: false,
            },
        }
    }

    /// Takes what was written since the last block. A value the plugin is not to be given goes to
    /// `synced`.
    pub(crate) fn sweep(&mut self, mut synced: impl FnMut(usize, Normalized)) {
        self.drain(|_, slot, value, _, _| synced(slot, value));
    }

    /// [`sweep`](Self::sweep) for a plugin that has every synced value already: an older one that
    /// waits is dropped. Returns whether the app
    /// [set](crate::param_sender::ParamSender::set_at_the_call) one of them.
    pub(crate) fn sweep_at_once(&mut self) -> bool {
        let mut set = false;
        self.drain(|pending, slot, _, what, turn| {
            if pending.values[slot].is_some_and(|(_, waiting)| waiting <= turn) {
                pending.remove(slot);
            }
            set |= what == SET_AT_THE_CALL;
        });
        set
    }

    fn drain(&mut self, mut synced: impl FnMut(&mut Pending, usize, Normalized, u64, u64)) {
        let pending = &mut self.pending;
        self.loading =
            self.carrier
                .drain_guarded(&self.loads, |slot, [bits, turn, what], epoch| {
                    pending.enter(epoch);
                    // The writer stores what a `Normalized` holds, so nothing is changed here.
                    let value = Normalized::clamped(f64::from_bits(bits));
                    if what == TO_GIVE {
                        pending.put(slot, value, turn);
                    } else {
                        if what == SET_AT_THE_CALL {
                            pending.at_call[slot] = turn;
                            pending.has_at_call = true;
                        }
                        synced(pending, slot, value, what, turn);
                    }
                });
        // With nothing written since the epoch ended, the drain yields nothing that says so.
        pending.enter(self.carrier.epoch());
        pending.retain_current(&self.turn_table);
    }

    /// Takes a value given on the audio side, the act of `turn`, over those swept so far and in
    /// the carrier's epoch. One the plugin has something newer than is dropped.
    pub(crate) fn put(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.pending.enter(self.carrier.epoch());
        if turn >= self.turn_table.turn_of(slot) {
            self.pending.put(slot, value, turn);
        }
    }

    /// The plugin wrote a value of the parameter in `slot` itself.
    pub(crate) fn plugin_wrote(&self, slot: usize) -> u64 {
        let turn = self.turn_table.draw();
        self.turn_table.advance(slot, turn);
        turn
    }

    /// The turn of the value waiting in `slot`, or 0.
    pub(crate) fn turn_waiting(&self, slot: usize) -> u64 {
        self.pending.values[slot].map_or(0, |(_, turn)| turn)
    }

    /// Takes `turn_table` as the table, which a server shares with its client.
    pub(crate) fn share(&mut self, turn_table: &TurnTable) {
        self.turn_table = turn_table.clone();
    }

    /// Whether any value still waits for a block.
    pub(crate) fn any_waiting(&self) -> bool {
        !self.pending.order.is_empty()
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
            .filter_map(|&slot| Some((slot, self.pending.values[slot]?.0)))
    }

    /// Every value the plugin has not taken, as `(slot, value)` in slot order.
    pub(crate) fn untaken(&self) -> impl Iterator<Item = (usize, Normalized)> + '_ {
        let values = self.pending.values.iter().enumerate();
        values.filter_map(|(slot, value)| Some((slot, (*value)?.0)))
    }

    /// The plugin took the first `count` of what was waiting: it now has those values. It also
    /// took pushed changes of the slots `pushed`, the act of `turn`, which replace an older value
    /// that had no room.
    pub(crate) fn delivered(
        &mut self,
        count: usize,
        pushed: impl Iterator<Item = usize>,
        turn: u64,
    ) {
        // A block that began while a state loaded may have played what the state replaces.
        if !self.loading && std::mem::take(&mut self.pending.has_at_call) {
            for (slot, turn) in self.pending.at_call.iter_mut().enumerate() {
                self.turn_table.advance(slot, std::mem::take(turn));
            }
        }
        let count = count.min(self.pending.order.len());
        for slot in self.pending.order.drain(..count) {
            if let Some((_, turn)) = self.pending.values[slot].take() {
                self.turn_table.advance(slot, turn);
            }
        }
        let mut is_replaced = false;
        for slot in pushed {
            // In a block that began while a state loaded, the plugin may load over the change: the
            // table does not say it has it, and a server's client sends it again.
            if !self.loading {
                self.turn_table.advance(slot, turn);
            }
            if self.pending.values[slot].is_some_and(|(_, waiting)| waiting < turn) {
                self.pending.values[slot] = None;
                is_replaced = true;
            }
        }
        // In one pass: there may be many of both.
        if is_replaced {
            let values = &self.pending.values;
            self.pending.order.retain(|&slot| values[slot].is_some());
        }
    }
}
