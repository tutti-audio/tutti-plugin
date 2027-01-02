//! The knobs: one cell for each parameter, set on any thread.

use std::collections::HashMap;
use std::sync::Arc;

use tutti_param::{Controls, Param, ParamBank, ParamList, ParamWrites, Stamp};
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
    /// Where each parameter's cell is.
    index: Arc<HashMap<ParamId, usize>>,
    bank: ParamBank,
}

/// Each knob under its parameter's id, as a number, so that a value of the app's controls with
/// this in it can derive [`Controls`].
impl Controls for SlotParams {
    fn list(&self, list: &mut ParamList) {
        let mut knobs: Vec<_> = self.index.iter().collect();
        knobs.sort_unstable_by_key(|&(_, &at)| at);
        for (&id, &at) in knobs {
            if let Some(param) = self.bank.param::<Normalized>(at) {
                list.field(&id.get().to_string(), &param);
            }
        }
    }
}

impl SlotParams {
    /// The knob of the parameter `id`, or `None` if the slot knows of none.
    #[must_use]
    pub fn param(&self, id: ParamId) -> Option<Param<Normalized>> {
        self.bank.param(*self.index.get(&id)?)
    }

    /// Whether a knob was turned and its value not yet given to the plugin.
    ///
    /// A value leaves its cell once, by one of two ways: a block takes it and sends it with the
    /// block, or the control side sets it while no block has one on its way. The plugin's own
    /// turns then say which is newer.
    pub(crate) fn has_writes(&self) -> bool {
        self.bank.has_writes()
    }
}

/// How far apart two values are that an `f32` makes of one: a format keeps a value on a scale of
/// its own, and reading it back rounds it.
const SAME: f64 = 1.0e-6;

/// The reading end of the knobs, under the slot's lock.
pub(crate) struct Knobs {
    ids: Arc<[ParamId]>,
    index: Arc<HashMap<ParamId, usize>>,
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
    /// A block has taken this one's value, and may not have sent it to the plugin.
    on_way: Box<[bool]>,
    /// The value the plugin has, as far as the knobs know: the last one given to it or read of
    /// it.
    has: Box<[f64]>,
    /// For a value a block took last, what the plugin had before it. Else NaN.
    before: Box<[f64]>,
    /// For a parameter whose reading is to be asked again, the value a block's replaced, which the
    /// plugin may still answer. Else NaN.
    replaced: Box<[f64]>,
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
        let mut index = HashMap::with_capacity(ids.len());
        for (at, &id) in ids.iter().enumerate() {
            index.entry(id).or_insert(at);
        }
        let index = Arc::new(index);
        let (bank, writes) = tutti_param::bank(values.iter().map(|&(_, value)| value.get()));
        let knobs = Knobs {
            ids,
            index: Arc::clone(&index),
            writes,
            takes: 0,
            taken_at: vec![0; values.len()].into(),
            edited_at: vec![0; values.len()].into(),
            edits: 0,
            driven: vec![false; values.len()].into(),
            on_way: vec![false; values.len()].into(),
            has: values.iter().map(|&(_, value)| value.get()).collect(),
            before: vec![f64::NAN; values.len()].into(),
            replaced: vec![f64::NAN; values.len()].into(),
        };
        (knobs, SlotParams { index, bank })
    }

    pub(crate) fn has_all(&self, ids: &[ParamId]) -> bool {
        ids.iter().all(|id| self.index.contains_key(id))
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = ParamId> + '_ {
        self.ids.iter().copied()
    }

    /// This point in time. With `is_value_on_way`, what the block that runs has taken counts
    /// as given after it: the plugin may not have it yet.
    pub(crate) fn now(&self, is_value_on_way: bool) -> Moment {
        Moment {
            stamp: self.writes.stamp(),
            takes: self.takes.saturating_sub(u64::from(is_value_on_way)),
            edits: self.edits,
        }
    }

    fn at(&self, id: ParamId) -> Option<usize> {
        self.index.get(&id).copied()
    }

    fn value_at(&self, at: usize) -> Option<Normalized> {
        Some(self.writes.bank().param::<Normalized>(at)?.load())
    }

    pub(crate) fn value(&self, id: ParamId) -> Option<Normalized> {
        self.value_at(self.at(id)?)
    }

    /// Gives the control side each value written since it was last taken. With
    /// `is_value_on_way`, those of the parameters a block has on its way stay written, and are
    /// taken once it has sent them.
    pub(crate) fn take_for_control(
        &mut self,
        is_value_on_way: bool,
        mut accept: impl FnMut(ParamId, Normalized),
    ) {
        // A take beside a block's is counted as the block's, so `now` still has both as newer.
        if !is_value_on_way {
            self.takes += 1;
        }
        let Knobs {
            ids,
            writes,
            takes,
            taken_at,
            on_way,
            has,
            before,
            ..
        } = self;
        writes.drain(|at, value| {
            if is_value_on_way && on_way[at] {
                return false;
            }
            if let Some(value) = Normalized::new(value) {
                accept(ids[at], value);
            }
            has[at] = value;
            before[at] = f64::NAN;
            taken_at[at] = *takes;
            true
        });
    }

    /// [`take_for_control`](Self::take_for_control) for a block, whose values are on their way
    /// until [`values_sent`](Self::values_sent). With `is_value_dropped`, what an earlier block
    /// took and did not send is turned again first. Without it, what an earlier block took was
    /// sent, whether or not that block could say so here. Returns whether anything is on its way. Nothing here allocates, frees,
    /// locks or waits.
    pub(crate) fn take_for_block(
        &mut self,
        is_value_dropped: bool,
        mut accept: impl FnMut(ParamId, Normalized) -> bool,
    ) -> bool {
        if is_value_dropped {
            self.turn_unsent_again();
        } else {
            self.values_sent();
        }
        self.takes += 1;
        let mut is_on_way = false;
        let Knobs {
            ids,
            writes,
            takes,
            taken_at,
            on_way,
            has,
            before,
            replaced,
            ..
        } = self;
        writes.drain(|at, value| {
            let is_taken = Normalized::new(value).is_none_or(|value| accept(ids[at], value));
            if is_taken {
                before[at] = has[at];
                // What a reading still to come may answer is what this one replaces.
                if !replaced[at].is_nan() {
                    replaced[at] = before[at];
                }
                has[at] = value;
                taken_at[at] = *takes;
                on_way[at] = true;
                is_on_way = true;
            }
            is_taken
        });
        is_on_way
    }

    /// The block has sent what it took.
    pub(crate) fn values_sent(&mut self) {
        self.on_way.fill(false);
    }

    /// Gives up every turn so far, and what a block has on its way: a state or a preset is to
    /// replace them. The block that has them turns nothing again when it goes.
    pub(crate) fn give_up_turns(&mut self) {
        self.discard_writes();
        self.on_way.fill(false);
    }

    /// Marks what a block took and did not send as turned again. It is on its way no more.
    pub(crate) fn turn_unsent_again(&mut self) {
        for (at, is_on_way) in self.on_way.iter_mut().enumerate() {
            if std::mem::take(is_on_way) {
                // The plugin has what it had.
                self.has[at] = std::mem::replace(&mut self.before[at], f64::NAN);
                self.writes.resend(at);
            }
        }
    }

    /// Marks the knobs in `places`, which [`forget_writes_of`](Self::forget_writes_of) gave, as
    /// turned again.
    pub(crate) fn turn_again_at(&mut self, places: &[usize]) {
        for &at in places {
            self.writes.resend(at);
        }
    }

    /// Marks the knobs of `ids` as turned again.
    pub(crate) fn turn_again_all(&mut self, ids: &[(ParamId, Normalized)]) {
        for &(id, _) in ids {
            if let Some(at) = self.at(id) {
                self.writes.resend(at);
            }
        }
    }

    /// Marks what was given a value after `moment` as turned again, for an instance that may not
    /// have it.
    pub(crate) fn turn_again(&mut self, moment: Moment) {
        let is_newer = self.newer_than(moment);
        for (at, is_newer) in is_newer.into_iter().enumerate() {
            if is_newer {
                self.writes.resend(at);
            }
        }
    }

    /// Marks what a block has taken since `moment` as turned again: what is loaded now would
    /// otherwise go over it.
    pub(crate) fn turn_taken_again(&mut self, moment: Moment) {
        for (at, &taken_at) in self.taken_at.iter().enumerate() {
            if taken_at > moment.takes {
                self.writes.resend(at);
            }
        }
    }

    /// Forgets that a knob was turned where the instance has its value already, as `had` says.
    /// Returns which those were, for [`turn_again_at`](Self::turn_again_at) if the instance does
    /// not come to play yet.
    pub(crate) fn forget_writes_of(&mut self, had: &[(ParamId, Normalized)]) -> Vec<usize> {
        // A take like any other: what was set since the last state stays newer than it.
        self.takes += 1;
        let mut has = vec![None; self.ids.len()];
        for &(id, value) in had {
            if let Some(at) = self.at(id) {
                has[at] = Some(value.get());
            }
        }
        let Knobs {
            writes,
            takes,
            taken_at,
            has: plugins,
            before,
            replaced,
            ..
        } = self;
        let mut forgotten = Vec::new();
        writes.drain(|at, value| {
            let is_had = has[at] == Some(value);
            if is_had {
                plugins[at] = value;
                before[at] = f64::NAN;
                replaced[at] = f64::NAN;
                taken_at[at] = *takes;
                forgotten.push(at);
            }
            is_had
        });
        forgotten
    }

    /// Whether a knob was turned and its value not yet taken.
    pub(crate) fn has_writes(&self) -> bool {
        self.writes.bank().has_writes()
    }

    /// Drops what was written: the cells keep it, and nothing is given.
    pub(crate) fn discard_writes(&mut self) {
        self.take_for_control(false, |_, _| {});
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
    ///
    /// Returns whether the plugin has to be asked again: a value of the app's was taken for it
    /// since, or is on its way, so this answer does not say which of the two it has now. While
    /// the app turns it the asking goes on, one at a time, and ends with the turns.
    ///
    /// `is_again` for an answer to such a further asking, right after a block. A plugin may still
    /// answer the value it had before the block then, as an Audio Unit in a process of its own
    /// does for a moment, so that one value is passed over. The limits of that:
    ///
    /// - A plugin that chose exactly that value, in that block or before it answered, is passed
    ///   over too: the knob then keeps what the app set.
    /// - What the plugin had is what the knobs last gave it or read of it. A plugin that rounds
    ///   what it is given, turned twice with no reading between, has its own rounding of the
    ///   first, which is not known here: a late answer of that is followed.
    pub(crate) fn follow(
        &mut self,
        id: ParamId,
        value: Normalized,
        asked: Moment,
        is_value_on_way: bool,
        is_again: bool,
    ) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        if self.driven[at] {
            return false;
        }
        let replaced = match is_again {
            true => std::mem::replace(&mut self.replaced[at], f64::NAN),
            false => f64::NAN,
        };
        // A block has taken the value since the asking, which may then have been answered first.
        let is_taken_since = self.taken_at[at] > asked.takes && !self.writes.is_written(at);
        if is_value_on_way && self.on_way[at] || is_taken_since {
            self.replaced[at] = self.before[at];
            return true;
        }
        if (value.get() - replaced).abs() <= SAME {
            return false;
        }
        if self.writes.follow(at, value.get(), asked.stamp) {
            self.has[at] = value.get();
            self.before[at] = f64::NAN;
            return false;
        }
        let is_unsure = !self.writes.is_written(at);
        if is_unsure {
            self.replaced[at] = self.before[at];
        }
        is_unsure
    }

    /// Sets the cell to a value that was saved, unless the app has set it since `since`.
    pub(crate) fn load(&mut self, id: ParamId, value: Normalized, since: Moment) {
        if let Some(at) = self.at(id)
            && self.writes.follow(at, value.get(), since.stamp)
        {
            self.has[at] = value.get();
            self.before[at] = f64::NAN;
            self.replaced[at] = f64::NAN;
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
        let is_unsure = self.newer_than(read)[at] || self.on_way[at];
        let now = self.writes.stamp();
        self.writes.follow(at, value.get(), now);
        self.has[at] = value.get();
        self.before[at] = f64::NAN;
        self.replaced[at] = f64::NAN;
        self.edits += 1;
        self.edited_at[at] = self.edits;
        is_unsure
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block that sent its values and found the knobs locked as it went has not said so. A
    /// later drop does not turn them again with its own: a state or a preset loaded since would
    /// lose to them.
    #[test]
    fn what_a_block_sent_is_not_turned_again() {
        let ids = [ParamId::new(1), ParamId::new(2)];
        let (mut knobs, params) = Knobs::new(&ids.map(|id| (id, Normalized::MIN)));
        let turn = |id| params.param(id).expect("a knob").store(Normalized::MAX);
        turn(ids[0]);
        assert!(knobs.take_for_block(false, |_, _| true));
        turn(ids[1]);
        assert!(knobs.take_for_block(false, |_, _| true));
        // The second block was dropped.
        let mut taken = Vec::new();
        knobs.take_for_block(true, |id, _| {
            taken.push(id);
            true
        });
        assert_eq!(taken, [ids[1]]);
    }
}
