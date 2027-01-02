//! The events an app has not taken yet. Those that say the same are merged, as the reports of a
//! plugin are, so the queue stays small however seldom it is read.

use std::collections::VecDeque;
use std::mem;

use tutti_plugin_types::{EditKind, Notice, Notices, ParamId};
use tutti_units::Losses;

use crate::calls::SlotEvent;

/// The most of the events that cannot be merged: gesture and group markers, answered calls and
/// ended instances, each counted apart.
const MOST: usize = 4096;

#[derive(Debug, Default)]
pub(crate) struct EventQueue {
    events: VecDeque<SlotEvent>,
    markers: usize,
    answered: usize,
    ended: usize,
    param_clears: usize,
    /// How many events were ever pushed, which says whether a call said anything.
    pushed: u64,
    /// The gestures and the groups of edits whose begin was passed on, and whose end was not.
    gestures: Vec<ParamId>,
    groups: usize,
}

fn is_marker(notice: &Notice) -> bool {
    matches!(
        notice,
        Notice::EditGroupBegin
            | Notice::EditGroupEnd
            | Notice::Edit {
                kind: EditKind::Begin | EditKind::End,
                ..
            }
    )
}

/// Whether a later `new` says what `old` said, for those where only the later stands.
fn is_replaced(old: &SlotEvent, new: &SlotEvent) -> bool {
    match (old, new) {
        (SlotEvent::Refused(old, _), SlotEvent::Refused(new, _)) => old == new,
        (SlotEvent::ValuesRead, SlotEvent::ValuesRead)
        | (SlotEvent::ParamsReplaced, SlotEvent::ParamsReplaced)
        | (SlotEvent::NeedsNewProcessor, SlotEvent::NeedsNewProcessor)
        | (SlotEvent::Failed(_), SlotEvent::Failed(_)) => true,
        _ => false,
    }
}

impl EventQueue {
    pub(crate) fn pushed(&self) -> u64 {
        self.pushed
    }

    pub(crate) fn push_back(&mut self, event: SlotEvent) {
        self.pushed += 1;
        match event {
            SlotEvent::Notice(notice) => self.push_notice(notice),
            SlotEvent::Answered { .. } if self.answered == MOST => self.lose(Losses::lost(1)),
            SlotEvent::Ended(_) if self.ended == MOST => self.lose(Losses::lost(1)),
            SlotEvent::Started { latency } => {
                let before = self.take(|old| matches!(old, SlotEvent::Started { .. }));
                let latency = latency.or(match before {
                    Some(SlotEvent::Started { latency }) => latency,
                    _ => None,
                });
                self.append(SlotEvent::Started { latency });
            }
            event => {
                self.take(|old| is_replaced(old, &event));
                self.append(event);
            }
        }
    }

    pub(crate) fn pop_front(&mut self) -> Option<SlotEvent> {
        let event = self.events.pop_front()?;
        self.forget(&event);
        Some(event)
    }

    /// Takes out every event that `is` does not keep.
    pub(crate) fn retain(&mut self, keeps: impl Fn(&SlotEvent) -> bool) {
        while let Some(at) = self.events.iter().position(|event| !keeps(event)) {
            self.remove(at);
        }
    }

    /// Ends the gestures and the groups of edits that are open, for an instance that goes: the
    /// app was told that they began, and no other will say that they ended.
    ///
    /// These ends go past the bound on markers, as one that was dropped would leave its gesture
    /// open for good. What is open has bounds of its own: a gesture for each parameter told of,
    /// and [`MOST`] groups.
    pub(crate) fn end_edits(&mut self) {
        let gestures = mem::take(&mut self.gestures).into_iter().map(|id| {
            let kind = EditKind::End;
            Notice::Edit { id, kind }
        });
        let groups = std::iter::repeat_n(Notice::EditGroupEnd, mem::take(&mut self.groups));
        for notice in gestures.chain(groups) {
            self.pushed += 1;
            self.append(SlotEvent::Notice(notice));
        }
    }

    /// Keeps what [`end_edits`](Self::end_edits) has to end.
    fn follow_edits(&mut self, notice: &Notice) {
        match notice {
            Notice::Edit {
                id,
                kind: EditKind::Begin,
            } if !self.gestures.contains(id) => self.gestures.push(*id),
            Notice::Edit {
                id,
                kind: EditKind::End,
            } => self.gestures.retain(|open| open != id),
            Notice::EditGroupBegin => self.groups = (self.groups + 1).min(MOST),
            Notice::EditGroupEnd => self.groups = self.groups.saturating_sub(1),
            _ => {}
        }
    }

    fn append(&mut self, event: SlotEvent) {
        match &event {
            SlotEvent::Notice(notice) if is_marker(notice) => self.markers += 1,
            SlotEvent::Notice(Notice::ParamClearRequested { .. }) => self.param_clears += 1,
            SlotEvent::Answered { .. } => self.answered += 1,
            SlotEvent::Ended(_) => self.ended += 1,
            _ => {}
        }
        self.events.push_back(event);
    }

    fn forget(&mut self, event: &SlotEvent) {
        match event {
            SlotEvent::Notice(notice) if is_marker(notice) => self.markers -= 1,
            SlotEvent::Notice(Notice::ParamClearRequested { .. }) => self.param_clears -= 1,
            SlotEvent::Answered { .. } => self.answered -= 1,
            SlotEvent::Ended(_) => self.ended -= 1,
            _ => {}
        }
    }

    fn remove(&mut self, at: usize) -> Option<SlotEvent> {
        let event = self.events.remove(at)?;
        self.forget(&event);
        Some(event)
    }

    /// Takes out the last event that `is` picks.
    fn take(&mut self, is: impl Fn(&SlotEvent) -> bool) -> Option<SlotEvent> {
        let at = self.events.iter().rposition(is)?;
        self.remove(at)
    }

    /// A loss is told after everything it may have cut. At most two [`SlotEvent::Lost`] wait: one
    /// with events behind it stays where it is, so that losses that do not stop cannot keep it
    /// from the reader, and the later ones are counted in a second, which moves to the end.
    fn lose(&mut self, mut losses: Losses) {
        let is_lost = |event: &SlotEvent| matches!(event, SlotEvent::Lost(_));
        let first = self.events.iter().position(is_lost);
        let last = self.events.iter().rposition(is_lost);
        let is_at_end = last.is_some_and(|at| at + 1 == self.events.len());
        if let Some(at) = last.filter(|_| first != last || is_at_end)
            && let Some(SlotEvent::Lost(before)) = self.remove(at)
        {
            losses += before;
        }
        self.events.push_back(SlotEvent::Lost(losses));
    }

    fn push_notice(&mut self, notice: Notice) {
        if is_marker(&notice) {
            if self.markers >= MOST {
                self.lose(Losses::lost(1));
            } else {
                self.follow_edits(&notice);
                self.append(SlotEvent::Notice(notice));
            }
            return;
        }
        if let Notice::Edit { id, .. } = notice {
            self.push_edit(id, notice);
            return;
        }
        let old = self.take(|event| {
            let SlotEvent::Notice(old) = event else {
                return false;
            };
            match (old, &notice) {
                (Notice::SetRefused { id }, Notice::SetRefused { id: other })
                | (
                    Notice::ParamClearRequested { id, .. },
                    Notice::ParamClearRequested { id: other, .. },
                ) => id == other,
                (old, new) => mem::discriminant(old) == mem::discriminant(new),
            }
        });
        if old.is_none()
            && matches!(notice, Notice::ParamClearRequested { .. })
            && self.param_clears == Notices::MAX_PARAM_CLEARS
        {
            self.lose(Losses::lost(1));
            return;
        }
        // Merged by the rule of a take of notices.
        let mut merged = Notices::default();
        if let Some(SlotEvent::Notice(old)) = old {
            merged.push(old);
        }
        merged.push(notice);
        for notice in merged {
            self.append(SlotEvent::Notice(notice));
        }
    }

    /// A value the user set replaces the one of the same parameter before it, within one gesture
    /// and one group.
    fn push_edit(&mut self, id: ParamId, notice: Notice) {
        for at in (0..self.events.len()).rev() {
            let SlotEvent::Notice(old) = &self.events[at] else {
                continue;
            };
            match old {
                Notice::EditGroupBegin | Notice::EditGroupEnd => break,
                Notice::Edit { id: of, kind } if *of == id => {
                    if matches!(kind, EditKind::Value(_)) {
                        self.remove(at);
                    }
                    break;
                }
                _ => {}
            }
        }
        self.append(SlotEvent::Notice(notice));
    }
}

#[cfg(test)]
mod tests {
    use tutti_plugin_types::{Error, ErrorKind};
    use tutti_units::{Latency, Normalized, Samples};

    use super::*;

    fn edit(id: u32, kind: EditKind) -> SlotEvent {
        SlotEvent::Notice(Notice::Edit {
            id: ParamId::new(id),
            kind,
        })
    }

    fn value(value: f64) -> EditKind {
        EditKind::Value(Normalized::new(value).expect("a value"))
    }

    fn taken(queue: &mut EventQueue) -> Vec<String> {
        std::iter::from_fn(|| queue.pop_front())
            .map(|event| format!("{event:?}"))
            .collect()
    }

    fn said(events: &[SlotEvent]) -> Vec<String> {
        events.iter().map(|event| format!("{event:?}")).collect()
    }

    #[test]
    fn what_says_the_same_is_merged() {
        let latency = Latency::new(Samples::new(8)).expect("a latency");
        let mut queue = EventQueue::default();
        for round in 0..1000 {
            let first = (round == 0).then_some(latency);
            queue.push_back(SlotEvent::Started { latency: first });
            queue.push_back(SlotEvent::ValuesRead);
            queue.push_back(edit(1, value(0.25)));
            queue.push_back(edit(1, value(0.5)));
            queue.push_back(SlotEvent::Notice(Notice::StateDirty));
        }
        let expected = [
            SlotEvent::Started {
                latency: Some(latency),
            },
            SlotEvent::ValuesRead,
            edit(1, value(0.5)),
            SlotEvent::Notice(Notice::StateDirty),
        ];
        assert_eq!(taken(&mut queue), said(&expected));
    }

    #[test]
    fn what_is_open_is_ended_once() {
        let marker = |notice| SlotEvent::Notice(notice);
        let mut queue = EventQueue::default();
        queue.push_back(marker(Notice::EditGroupBegin));
        queue.push_back(edit(1, EditKind::Begin));
        queue.push_back(edit(2, EditKind::Begin));
        queue.push_back(edit(2, EditKind::End));
        let _ = taken(&mut queue);
        queue.end_edits();
        let expected = [edit(1, EditKind::End), marker(Notice::EditGroupEnd)];
        assert_eq!(taken(&mut queue), said(&expected));
        queue.end_edits();
        assert_eq!(taken(&mut queue), Vec::<String>::new());
    }

    #[test]
    fn what_is_open_is_ended_also_in_a_full_queue() {
        let marker = |notice| SlotEvent::Notice(notice);
        let mut queue = EventQueue::default();
        queue.push_back(marker(Notice::EditGroupBegin));
        queue.push_back(edit(1, EditKind::Begin));
        // Markers nobody takes, until no more are kept.
        for _ in 0..MOST {
            queue.push_back(edit(2, EditKind::Begin));
            queue.push_back(edit(2, EditKind::End));
        }
        queue.end_edits();
        // A marker after them is still refused.
        queue.push_back(edit(3, EditKind::Begin));
        let events = taken(&mut queue);
        let expected = [edit(1, EditKind::End), marker(Notice::EditGroupEnd)];
        let ends = said(&expected);
        for end in &ends {
            assert!(events.contains(end), "no {end}");
        }
        assert!(!events.contains(&said(&[edit(3, EditKind::Begin)])[0]));
    }

    #[test]
    fn what_cannot_be_merged_is_bounded_and_counted() {
        let mut queue = EventQueue::default();
        for _ in 0..MOST + 10 {
            queue.push_back(edit(1, EditKind::Begin));
            queue.push_back(SlotEvent::Ended(Error::new(ErrorKind::Gone, "gone")));
        }
        let events: Vec<_> = std::iter::from_fn(|| queue.pop_front()).collect();
        let lost: u64 = events
            .iter()
            .filter_map(|event| match event {
                SlotEvent::Lost(lost) => Some(lost.total()),
                _ => None,
            })
            .sum();
        assert_eq!(lost, 20);
        assert_eq!(events.len() - 2 * MOST, 1, "one report of the loss");
        // Taken out, there is room again.
        queue.push_back(edit(1, EditKind::End));
        assert_eq!(taken(&mut queue).len(), 1);
    }
}
