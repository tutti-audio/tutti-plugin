//! Telling an edit a plugin's user made from one that only repeats what the host gave.
//!
//! An Audio Unit tells its observers of a value a block brought, and of what a state or a preset
//! loaded, as it does of a turn in its window, and only later. Passed on, such a report would count
//! as newer than what the app has set since, and undo it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use tutti_plugin_types::{EditKind, Notice, ParamId};
use tutti_units::Normalized;

/// How many of the last values pushed to blocks are kept of a parameter.
const PUSHED_KEPT: u32 = 32;

/// A place of [`PushedValues`] that nothing was written to: its value is a NaN, which no push is.
const NOTHING: u64 = u64::MAX;

/// The last values pushed to blocks for one parameter, as the format was given them. The audio
/// thread writes, one at a time, and the main thread reads: nothing allocates, locks or waits.
#[derive(Debug)]
pub(crate) struct PushedValues {
    /// How many values were pushed, wrapping.
    count: AtomicU32,
    /// A value's bits below its number.
    values: [AtomicU64; PUSHED_KEPT as usize],
}

impl Default for PushedValues {
    fn default() -> PushedValues {
        PushedValues {
            count: AtomicU32::new(0),
            values: [const { AtomicU64::new(NOTHING) }; PUSHED_KEPT as usize],
        }
    }
}

impl PushedValues {
    /// A block is given `value`.
    pub(crate) fn record(&self, value: f32) {
        // Relaxed: only this side writes the count.
        let number = self.count.load(Ordering::Relaxed).wrapping_add(1);
        let word = u64::from(number) << 32 | u64::from(value.to_bits());
        self.values[(number % PUSHED_KEPT) as usize].store(word, Ordering::Relaxed);
        // Release, for the reader's Acquire of what this number has.
        self.count.store(number, Ordering::Release);
    }

    fn count(&self) -> u32 {
        self.count.load(Ordering::Acquire)
    }

    /// The values pushed after the first `count`, newest first, as far as they are kept.
    fn since(&self, count: u32) -> impl Iterator<Item = f32> + '_ {
        let newest = self.count();
        let kept = newest.wrapping_sub(count).min(PUSHED_KEPT);
        (0..kept).filter_map(move |back| {
            let number = newest.wrapping_sub(back);
            let word = self.values[(number % PUSHED_KEPT) as usize].load(Ordering::Relaxed);
            // One written over since is newer than what was asked for here.
            let value = f32::from_bits(word as u32);
            ((word >> 32) as u32 == number && !value.is_nan()).then_some(value)
        })
    }

    /// The values that are kept, newest first.
    fn newest(&self) -> impl Iterator<Item = f32> + '_ {
        self.since(self.count().wrapping_sub(PUSHED_KEPT))
    }
}

/// What the host gave one parameter that an edit may only repeat.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct GivenValue {
    /// What was last set at a call.
    set: Option<Normalized>,
    /// How many values had been pushed at that set, or at the last load.
    set_at: u32,
    /// What the last state or preset loaded.
    loaded: Option<Normalized>,
    /// The plugin has changed the parameter since `set` or `loaded`, neither of which is what it
    /// was last given any more. Both are still what it was given.
    is_changed: bool,
}

impl GivenValue {
    /// The app set `value` at a call.
    pub(crate) fn set(&mut self, value: Option<Normalized>, pushed: Option<&PushedValues>) {
        self.set = value;
        self.set_at = count_of(pushed);
        self.is_changed = false;
    }

    /// A state or preset loaded `value`, which replaces all that was given before.
    pub(crate) fn load(&mut self, value: Option<Normalized>, pushed: Option<&PushedValues>) {
        self.forget(pushed);
        self.loaded = value;
    }

    /// The plugin has something newer than what was set at a call.
    pub(crate) fn forget_set(&mut self) {
        self.set = None;
    }

    /// The plugin's user, or the plugin itself, has changed the parameter: what was set or
    /// loaded before is no longer what the host gave. A push may still be told, later than this.
    pub(crate) fn forget(&mut self, pushed: Option<&PushedValues>) {
        *self = GivenValue {
            set: None,
            set_at: count_of(pushed),
            loaded: None,
            is_changed: false,
        };
    }

    /// The plugin says its values are new, as after a preset chosen in its window, and reads
    /// `standing` now: what was last given is the last no longer, if the parameter reads another
    /// value. In a process other than the host's it may still read the value from before a block
    /// that has just run; a later turn back to just that value is then taken for a repeat.
    pub(crate) fn note_change(
        &mut self,
        standing: Option<Normalized>,
        pushed: Option<&PushedValues>,
        normalize: impl Fn(f32) -> Option<Normalized>,
    ) {
        let last = self.last(pushed, normalize);
        if last.is_some() && standing.is_some() && last != standing {
            self.set_at = count_of(pushed);
            self.is_changed = true;
        }
    }

    /// The last value given, where the plugin has not changed the parameter since.
    fn last(
        &self,
        pushed: Option<&PushedValues>,
        normalize: impl Fn(f32) -> Option<Normalized>,
    ) -> Option<Normalized> {
        let called = self.set.or(self.loaded).filter(|_| !self.is_changed);
        pushed
            .and_then(|pushed| pushed.since(self.set_at).next())
            .and_then(normalize)
            .or(called)
    }

    /// The pushed values are gone with their activation, or a new one starts to count.
    pub(crate) fn restart_count(&mut self) {
        self.set = None;
        self.set_at = 0;
    }

    /// Whether an edit to `value` with no gesture around it only repeats what the host gave, when
    /// the parameter reads `standing` now. One that does not is the plugin's news, and from then
    /// on what was set or loaded before is not repeated.
    ///
    /// It repeats the host if it is the last value given, or an earlier one that no longer
    /// stands. An earlier one that the parameter does read now is a change back to it, which is
    /// news. `normalize` gives a pushed value as an edit would have it.
    ///
    /// A unit in another process can read the value from before for a moment after a block. That
    /// can take a late repeat of that value for news, as if there were no filter. It drops no
    /// change of the unit's: by the time one is told, the reading has it.
    pub(crate) fn is_repeated_by(
        &mut self,
        value: Normalized,
        standing: Option<Normalized>,
        pushed: Option<&PushedValues>,
        normalize: impl Fn(f32) -> Option<Normalized>,
    ) -> bool {
        let last = self.last(pushed, &normalize);
        let was_given = self.set == Some(value)
            || self.loaded == Some(value)
            || pushed
                .into_iter()
                .flat_map(PushedValues::newest)
                .any(|pushed| normalize(pushed) == Some(value));
        let is_repeated =
            last == Some(value) || was_given && standing.is_some_and(|standing| standing != value);
        if !is_repeated {
            self.forget(pushed);
        }
        is_repeated
    }
}

/// What the host gave the parameters of a plugin, for as long as it is loaded.
#[derive(Debug, Default)]
pub(crate) struct GivenValues {
    values: BTreeMap<ParamId, GivenValue>,
    /// While the plugin is active, what was pushed to its blocks, sorted by id.
    pushed: Option<Arc<[(ParamId, PushedValues)]>>,
}

impl GivenValues {
    /// An activation starts: its processor records what it pushes in what this returns, which
    /// has the order of `ids`, sorted.
    pub(crate) fn activate(
        &mut self,
        ids: impl Iterator<Item = ParamId>,
    ) -> Arc<[(ParamId, PushedValues)]> {
        let pushed: Arc<[_]> = ids.map(|id| (id, PushedValues::default())).collect();
        self.values.values_mut().for_each(GivenValue::restart_count);
        self.pushed = Some(Arc::clone(&pushed));
        pushed
    }

    pub(crate) fn deactivate(&mut self) {
        self.values.values_mut().for_each(GivenValue::restart_count);
        self.pushed = None;
    }

    /// [`GivenValue::set`].
    pub(crate) fn set(&mut self, id: ParamId, value: Option<Normalized>) {
        let pushed = pushed_of(self.pushed.as_deref(), id);
        self.values.entry(id).or_default().set(value, pushed);
    }

    /// [`GivenValue::load`].
    pub(crate) fn load(&mut self, id: ParamId, value: Option<Normalized>) {
        let pushed = pushed_of(self.pushed.as_deref(), id);
        self.values.entry(id).or_default().load(value, pushed);
    }

    /// [`GivenValue::forget_set`].
    pub(crate) fn forget_set(&mut self, id: ParamId) {
        if let Some(given) = self.values.get_mut(&id) {
            given.forget_set();
        }
    }

    /// [`GivenValue::forget`].
    pub(crate) fn forget(&mut self, id: ParamId) {
        let pushed = pushed_of(self.pushed.as_deref(), id);
        self.values.entry(id).or_default().forget(pushed);
    }

    /// Nothing given so far is repeated from here.
    pub(crate) fn forget_all(&mut self) {
        for (&id, given) in &mut self.values {
            given.forget(pushed_of(self.pushed.as_deref(), id));
        }
        for (id, pushed) in self.pushed.iter().flat_map(|pushed| pushed.iter()) {
            self.values.entry(*id).or_default().forget(Some(pushed));
        }
    }

    /// [`GivenValue::note_change`].
    pub(crate) fn note_change(
        &mut self,
        id: ParamId,
        standing: Option<Normalized>,
        normalize: impl Fn(f32) -> Option<Normalized>,
    ) {
        let pushed = pushed_of(self.pushed.as_deref(), id);
        let given = self.values.entry(id).or_default();
        given.note_change(standing, pushed, normalize);
    }

    /// [`GivenValue::is_repeated_by`].
    pub(crate) fn is_repeated_by(
        &mut self,
        id: ParamId,
        value: Normalized,
        standing: Option<Normalized>,
        normalize: impl Fn(f32) -> Option<Normalized>,
    ) -> bool {
        let pushed = pushed_of(self.pushed.as_deref(), id);
        let given = self.values.entry(id).or_default();
        given.is_repeated_by(value, standing, pushed, normalize)
    }
}

fn pushed_of(pushed: Option<&[(ParamId, PushedValues)]>, id: ParamId) -> Option<&PushedValues> {
    let pushed = pushed?;
    let at = pushed.binary_search_by_key(&id, |(id, _)| *id).ok()?;
    Some(&pushed[at].1)
}

fn count_of(pushed: Option<&PushedValues>) -> u32 {
    pushed.map_or(0, PushedValues::count)
}

/// Of the reports that were there as a load returned, made before it or during it, drops the
/// values of each parameter whose last one is not what `reading` says it reads now: the load has
/// replaced them. Gestures are kept.
pub(crate) fn keep_made_in_load(
    reports: &mut Vec<Notice>,
    reading: impl Fn(ParamId) -> Option<Normalized>,
) {
    let mut last = BTreeMap::new();
    for report in reports.iter() {
        if let Notice::Edit {
            id,
            kind: EditKind::Value(value),
        } = report
        {
            last.insert(*id, *value);
        }
    }
    last.retain(|&id, &mut value| reading(id) != Some(value));
    reports.retain(|report| match report {
        Notice::Edit {
            id,
            kind: EditKind::Value(_),
        } => !last.contains_key(id),
        _ => true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: f32) -> Normalized {
        Normalized::new(f64::from(value)).expect("in range")
    }

    fn normalize(value: f32) -> Option<Normalized> {
        Some(at(value))
    }

    /// Whether the host holds back an edit to `value` while the parameter reads `standing`.
    fn is_held_back(
        given: &mut GivenValue,
        pushed: &PushedValues,
        value: f32,
        standing: f32,
    ) -> bool {
        given.is_repeated_by(at(value), Some(at(standing)), Some(pushed), normalize)
    }

    #[test]
    fn a_late_report_of_a_pushed_value_does_not_undo_a_later_set() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.125);
        given.set(Some(at(0.75)), Some(&pushed));
        assert!(is_held_back(&mut given, &pushed, 0.125, 0.75));
    }

    #[test]
    fn a_report_of_the_last_push_is_no_edit_whatever_the_parameter_reads() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.125);
        pushed.record(0.25);
        assert!(is_held_back(&mut given, &pushed, 0.125, 0.25));
        assert!(is_held_back(&mut given, &pushed, 0.25, 0.125));
    }

    #[test]
    fn a_turn_back_to_an_earlier_value_is_an_edit() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.125);
        given.set(Some(at(0.75)), Some(&pushed));
        // The user turned it in the window, and the parameter reads it.
        assert!(!is_held_back(&mut given, &pushed, 0.125, 0.125));
    }

    #[test]
    fn a_value_the_plugin_moves_to_is_an_edit_and_ends_the_record() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.125);
        pushed.record(0.25);
        assert!(!is_held_back(&mut given, &pushed, 0.5, 0.5));
        // A push can be told later than that, and is still an echo where it does not stand.
        assert!(is_held_back(&mut given, &pushed, 0.125, 0.5));
        assert!(!is_held_back(&mut given, &pushed, 0.25, 0.25));
    }

    #[test]
    fn what_a_load_gave_is_no_edit_until_something_newer_is_given() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.125);
        given.load(Some(at(0.5)), Some(&pushed));
        assert!(is_held_back(&mut given, &pushed, 0.5, 0.5));
        // Pushed before the load, and told after it: the parameter reads what was loaded.
        assert!(is_held_back(&mut given, &pushed, 0.125, 0.5));

        given.load(Some(at(0.5)), Some(&pushed));
        pushed.record(0.25);
        // A change back to what the load gave, which the parameter reads.
        assert!(!is_held_back(&mut given, &pushed, 0.5, 0.5));
    }

    #[test]
    fn a_turn_back_to_what_was_set_before_new_values_is_an_edit() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        given.set(Some(at(0.75)), Some(&pushed));
        // A preset of the plugin's own.
        given.note_change(Some(at(0.5)), Some(&pushed), normalize);
        assert!(!is_held_back(&mut given, &pushed, 0.75, 0.75));
    }

    #[test]
    fn a_late_report_of_a_value_set_before_new_values_does_not_pass() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        given.set(Some(at(0.75)), Some(&pushed));
        given.note_change(Some(at(0.5)), Some(&pushed), normalize);
        assert!(is_held_back(&mut given, &pushed, 0.75, 0.5));
    }

    #[test]
    fn new_values_leave_the_last_of_a_parameter_that_reads_as_it() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.25);
        given.note_change(Some(at(0.25)), Some(&pushed), normalize);
        assert!(is_held_back(&mut given, &pushed, 0.25, 0.25));
    }

    #[test]
    fn what_the_plugin_tells_of_its_new_values_is_an_edit() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        given.set(Some(at(0.875)), Some(&pushed));
        given.note_change(Some(at(0.25)), Some(&pushed), normalize);
        assert!(!is_held_back(&mut given, &pushed, 0.25, 0.25));
    }

    #[test]
    fn a_place_nothing_was_pushed_to_holds_no_value() {
        let pushed = PushedValues::default();
        assert_eq!(pushed.newest().next(), None);
        pushed.record(0.0);
        assert_eq!(pushed.newest().collect::<Vec<_>>(), [0.0]);
    }

    #[test]
    fn values_pushed_before_any_set_are_known_by_their_parameter() {
        let ids = [ParamId::new(1), ParamId::new(2)];
        let mut given = GivenValues::default();
        let pushed = given.activate(ids.into_iter());
        pushed[1].1.record(0.125);
        assert!(!given.is_repeated_by(ids[0], at(0.125), Some(at(0.5)), normalize));
        assert!(given.is_repeated_by(ids[1], at(0.125), Some(at(0.5)), normalize));
        given.forget_all();
        assert!(given.is_repeated_by(ids[1], at(0.125), Some(at(0.5)), normalize));
        // The parameter reads it: it is there again.
        assert!(!given.is_repeated_by(ids[1], at(0.125), Some(at(0.125)), normalize));
    }

    #[test]
    fn what_a_load_gave_is_known_across_an_activation() {
        let id = ParamId::new(1);
        let mut given = GivenValues::default();
        given.load(id, Some(at(0.5)));
        let pushed = given.activate([id].into_iter());
        pushed[0].1.record(0.125);
        assert!(given.is_repeated_by(id, at(0.5), Some(at(0.125)), normalize));
        given.deactivate();
        assert!(given.is_repeated_by(id, at(0.5), Some(at(0.5)), normalize));
    }

    #[test]
    fn only_the_last_values_are_kept() {
        let pushed = PushedValues::default();
        let mut given = GivenValue::default();
        pushed.record(0.125);
        for _ in 0..PUSHED_KEPT {
            pushed.record(0.25);
        }
        assert!(!is_held_back(&mut given, &pushed, 0.125, 0.5));
    }

    #[test]
    fn a_count_that_wraps_keeps_the_record() {
        let pushed = PushedValues {
            count: AtomicU32::new(u32::MAX),
            ..PushedValues::default()
        };
        let mut given = GivenValue::default();
        given.forget(Some(&pushed));
        pushed.record(0.125);
        pushed.record(0.25);
        assert!(is_held_back(&mut given, &pushed, 0.125, 0.25));
    }

    fn value(id: u32, value: f64) -> Notice {
        Notice::Edit {
            id: ParamId::new(id),
            kind: EditKind::Value(Normalized::new(value).expect("a normalized value")),
        }
    }

    fn begin(id: u32) -> Notice {
        Notice::Edit {
            id: ParamId::new(id),
            kind: EditKind::Begin,
        }
    }

    #[test]
    fn edits_of_a_load_that_end_where_the_parameter_reads_are_all_kept() {
        let made = vec![begin(1), value(1, 0.25), value(1, 0.5), value(2, 0.75)];
        let mut reports = made.clone();
        keep_made_in_load(&mut reports, |id| {
            Normalized::new(if id.get() == 1 { 0.5 } else { 0.75 })
        });
        assert_eq!(reports, made);
    }

    #[test]
    fn values_a_load_has_replaced_are_dropped_for_their_parameter_alone() {
        let mut reports = vec![begin(1), value(1, 0.5), value(1, 0.25), value(2, 0.75)];
        keep_made_in_load(&mut reports, |id| {
            Normalized::new(if id.get() == 1 { 0.5 } else { 0.75 })
        });
        assert_eq!(reports, [begin(1), value(2, 0.75)]);
    }

    #[test]
    fn a_value_of_a_parameter_that_reads_nothing_is_dropped() {
        let mut reports = vec![value(1, 0.5)];
        keep_made_in_load(&mut reports, |_| None);
        assert_eq!(reports, []);
    }
}
