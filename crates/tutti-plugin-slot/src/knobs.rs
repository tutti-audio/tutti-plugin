//! The knobs: one cell for each parameter, set on any thread.

use std::sync::Arc;

use tutti_param::{Param, ParamBank, ParamWrites, Stamp};
use tutti_plugin_types::ParamId;
use tutti_units::Normalized;

/// The knobs of a slot, from [`PluginSlot::params`](crate::PluginSlot::params). Clone it to where
/// the knobs are turned: every clone, and the slot, have the same cells.
///
/// A value stored in a cell reaches the plugin with the next block, or with the slot's next look
/// at the plugin. A cell keeps its value when the plugin is replaced, and follows what the plugin
/// changes by itself.
#[derive(Debug, Clone)]
pub struct SlotParams {
    ids: Arc<[ParamId]>,
    bank: ParamBank,
}

impl SlotParams {
    /// The knob of the parameter `id`, or `None` if the slot knows of none.
    #[must_use]
    pub fn param(&self, id: ParamId) -> Option<Param<Normalized>> {
        self.bank.param(self.ids.iter().position(|&i| i == id)?)
    }

    /// Whether a knob was turned and its value not yet given to the plugin.
    pub(crate) fn has_writes(&self) -> bool {
        self.bank.has_writes()
    }
}

/// The reading end of the knobs, under the slot's lock.
pub(crate) struct Knobs {
    ids: Arc<[ParamId]>,
    writes: ParamWrites,
    /// How often the writes have been taken.
    takes: u64,
    /// The last take that had each cell's value, or 0.
    taken_at: Box<[u64]>,
    /// The number of each cell's last edit in the plugin's window, or 0.
    edited_at: Box<[u64]>,
    edits: u64,
    /// The app pushes this one's value in every block: its cell stays what the app set.
    driven: Box<[bool]>,
}

/// A point between the writes and edits of the knobs.
#[derive(Clone, Copy)]
pub(crate) struct Moment {
    stamp: Stamp,
    takes: u64,
    edits: u64,
}

impl Knobs {
    pub(crate) fn new(values: &[(ParamId, Normalized)]) -> (Knobs, SlotParams) {
        let ids: Arc<[ParamId]> = values.iter().map(|&(id, _)| id).collect();
        let (bank, writes) = tutti_param::bank(values.iter().map(|&(_, value)| value.get()));
        let knobs = Knobs {
            ids: Arc::clone(&ids),
            writes,
            takes: 0,
            taken_at: vec![0; values.len()].into(),
            edited_at: vec![0; values.len()].into(),
            edits: 0,
            driven: vec![false; values.len()].into(),
        };
        (knobs, SlotParams { ids, bank })
    }

    pub(crate) fn has_all(&self, ids: &[ParamId]) -> bool {
        ids.iter().all(|id| self.ids.contains(id))
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = ParamId> + '_ {
        self.ids.iter().copied()
    }

    pub(crate) fn now(&self) -> Moment {
        Moment {
            stamp: self.writes.stamp(),
            takes: self.takes,
            edits: self.edits,
        }
    }

    fn at(&self, id: ParamId) -> Option<usize> {
        self.ids.iter().position(|&i| i == id)
    }

    fn value_at(&self, at: usize) -> Option<Normalized> {
        Some(self.writes.bank().param::<Normalized>(at)?.load())
    }

    pub(crate) fn value(&self, id: ParamId) -> Option<Normalized> {
        self.value_at(self.at(id)?)
    }

    /// Gives `accept` each value written since it was last taken. What it says no to stays
    /// written. Nothing here allocates, frees, locks or waits, so a block may call it.
    pub(crate) fn take(&mut self, mut accept: impl FnMut(ParamId, Normalized) -> bool) {
        self.takes += 1;
        let Knobs {
            ids,
            writes,
            takes,
            taken_at,
            ..
        } = self;
        writes.drain(|at, value| {
            let is_taken = Normalized::new(value).is_none_or(|value| accept(ids[at], value));
            if is_taken {
                taken_at[at] = *takes;
            }
            is_taken
        });
    }

    /// Drops what was written: the cells keep it, and nothing is given.
    pub(crate) fn discard_writes(&mut self) {
        self.take(|_, _| true);
    }

    /// Whether each cell was written, or edited in the window, after `moment`.
    fn newer_than(&mut self, moment: Moment) -> Vec<bool> {
        let mut is_newer: Vec<bool> = (0..self.ids.len())
            .map(|at| {
                // What the plugin has of a driven one is never the cell's, so the cell goes over.
                self.driven[at]
                    || self.edited_at[at] > moment.edits
                    || self.taken_at[at] > moment.takes
            })
            .collect();
        // Offered and refused: seen, and still written.
        self.writes.drain(|at, _| {
            is_newer[at] = true;
            false
        });
        is_newer
    }

    /// The knobs given a value after `moment`, which goes over a state from then.
    pub(crate) fn newer(&mut self, moment: Moment) -> Vec<(ParamId, Normalized)> {
        let is_newer = self.newer_than(moment);
        (0..self.ids.len())
            .filter(|&at| is_newer[at])
            .filter_map(|at| Some((self.ids[at], self.value_at(at)?)))
            .collect()
    }

    /// Sets the cell to a value the plugin had when it was asked at `asked`, unless the app has
    /// set it since.
    pub(crate) fn follow(&mut self, id: ParamId, value: Normalized, asked: Moment) {
        if let Some(at) = self.at(id)
            && !self.driven[at]
        {
            self.writes.follow(at, value.get(), asked.stamp);
        }
    }

    /// Sets the cell to a value that was saved, unless the app has set it since `since`.
    pub(crate) fn load(&mut self, id: ParamId, value: Normalized, since: Moment) {
        if let Some(at) = self.at(id) {
            self.writes.follow(at, value.get(), since.stamp);
        }
    }

    /// The knobs the app drives are `params` from here. One it no longer drives is given to the
    /// plugin again, which has what was pushed last.
    pub(crate) fn set_driven(&mut self, params: &[ParamId]) {
        for (at, id) in self.ids.iter().enumerate() {
            let is_driven = params.contains(id);
            if self.driven[at] && !is_driven {
                self.writes.resend(at);
            }
            self.driven[at] = is_driven;
        }
    }

    /// The plugin's user changed it in the window. Returns whether the app has set it since
    /// `read`: which of the two the plugin has, only a reading tells.
    pub(crate) fn edit(&mut self, id: ParamId, value: Normalized, read: Moment) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        if self.driven[at] {
            return false;
        }
        let is_unsure = self.newer_than(read)[at];
        let now = self.writes.stamp();
        self.writes.follow(at, value.get(), now);
        self.edits += 1;
        self.edited_at[at] = self.edits;
        is_unsure
    }
}
