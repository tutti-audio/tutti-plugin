//! The gestures that blocks and flushes changed and no reply has said yet.

use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::wire::block::{self, Put};

/// Each parameter once, with whether a gesture is open on it now, so never longer than the number of parameters, which
/// is the room it was allocated with.
pub(super) struct Gestures(Vec<(ParamId, bool)>);

impl Gestures {
    pub(super) fn new(params: usize) -> Gestures {
        Gestures(Vec::with_capacity(params))
    }

    pub(super) fn changed(&mut self, id: ParamId, open: bool) {
        if let Some(waiting) = self.0.iter_mut().find(|(other, _)| *other == id) {
            waiting.1 = open;
        } else if self.0.len() < self.0.capacity() {
            self.0.push((id, open));
        }
    }

    /// Writes `most` at most, behind their count; those a reply has no room for go with the next one.
    pub(super) fn put(&mut self, put: &mut Put<'_>, most: usize) {
        let said = self.0.len().min(most);
        put.count(said);
        for (id, open) in self.0.drain(..said) {
            block::put_gesture(put, id, open);
        }
    }
}
