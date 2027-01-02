//! Whether the plugin's user has a gesture open on each parameter of one activation, for
//! [`Processor::in_gesture`](crate::Processor::in_gesture).
//!
//! Who writes it the format decides. A gesture of a VST 3 plugin or an Audio Unit begins and ends
//! on the server's main thread, with or without blocks, so the connection's reader writes it from
//! the edit notices, before it adds each to those a take returns. A CLAP gesture begins and ends in
//! a block or flush, so the processor writes what the answer to one says, as it takes that answer;
//! one that the end of the plugin's editor ended the reader writes too, from the message that says
//! so. The two keep no order between them, so each CLAP gesture is named by its number, and the
//! newer of what was heard stays ([`GestureState`]).

use tutti_plugin_types::ParamId;
use tutti_plugin_types::gesture_ends::GestureState;

pub(crate) struct Gestures {
    /// In id order.
    open: Box<[(ParamId, GestureState)]>,
}

impl Gestures {
    /// For the parameters `ids`, which are in order.
    pub(crate) fn new(ids: impl Iterator<Item = ParamId>) -> Gestures {
        Gestures {
            open: ids.map(|id| (id, GestureState::new())).collect(),
        }
    }

    fn state(&self, id: ParamId) -> Option<&GestureState> {
        let at = self.open.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        Some(&self.open[at].1)
    }

    /// Takes that a gesture is open on `id` or not, of a format whose gestures have one writer.
    pub(crate) fn set(&self, id: ParamId, open: bool) {
        if let Some(state) = self.state(id) {
            state.set(open);
        }
    }

    /// Takes that the gesture on `id` with this number is open or has ended.
    pub(crate) fn hear(&self, id: ParamId, number: u32, open: bool) {
        if let Some(state) = self.state(id) {
            state.hear(number, open);
        }
    }

    pub(crate) fn get(&self, id: ParamId) -> bool {
        self.state(id).is_some_and(GestureState::is_open)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::notice_tracker::NoticeTracker;

    /// The message of an editor's end and the answers to blocks arrive in either order.
    #[test]
    fn an_editors_end_ends_the_gestures_it_names_and_no_other() {
        let [before, ended] = [ParamId::new(1), ParamId::new(2)];
        let gestures = Arc::new(Gestures::new([before, ended].into_iter()));
        let turn_table = tutti_plugin_types::turn_table::TurnTable::new(2);
        let (values, _waiting) =
            crate::values::channel(vec![(before, None), (ended, None)], turn_table);
        let tracker = NoticeTracker {
            format: tutti_plugin_db::Format::Clap,
            gestures: Arc::clone(&gestures),
            values,
        };
        gestures.hear(before, 1, true);
        gestures.hear(ended, 1, true);
        tracker.editor_ended(&[(ended, 1)]);
        assert!(gestures.get(before));
        assert!(!gestures.get(ended));

        // An answer from before the end, on its way.
        gestures.hear(ended, 1, true);
        assert!(!gestures.get(ended));

        // One begun anew, whose answer came before the message did.
        gestures.hear(ended, 2, true);
        tracker.editor_ended(&[(ended, 1)]);
        assert!(gestures.get(ended));
    }
}
