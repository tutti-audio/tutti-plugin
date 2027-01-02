//! The gestures that blocks and flushes changed and no reply has said yet.

use tutti_param::ParamId;
use tutti_plugin_wire::block::{self, Put};

/// Each parameter once, with the number of its latest gesture and whether that is open, so never
/// longer than the number of parameters, which is the room it was allocated with.
pub(super) struct Gestures(Vec<(ParamId, u32, bool)>);

impl Gestures {
    pub(super) fn new(params: usize) -> Gestures {
        Gestures(Vec::with_capacity(params))
    }

    pub(super) fn changed(&mut self, id: ParamId, number: u32, open: bool) {
        if let Some(waiting) = self.0.iter_mut().find(|(other, ..)| *other == id) {
            *waiting = (id, number, open);
        } else if self.0.len() < self.0.capacity() {
            self.0.push((id, number, open));
        }
    }

    /// Writes `most` at most, behind their count; those a reply has no room for go with the next
    /// one.
    pub(super) fn put(&mut self, put: &mut Put<'_>, most: usize) {
        let said = self.0.len().min(most);
        put.count(said);
        for (id, number, open) in self.0.drain(..said) {
            block::put_gesture(put, id, number, open);
        }
    }
}
