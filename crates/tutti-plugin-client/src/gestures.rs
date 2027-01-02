//! Whether the plugin's user has a gesture open on each parameter of one activation, for
//! [`Processor::in_gesture`](crate::Processor::in_gesture).
//!
//! One side writes it, which the format decides, but for a CLAP plugin's editor closing, at which
//! the connection's reader forgets them all. A CLAP gesture begins and ends in a block or flush, so
//! the processor writes what the answer to one says, as it takes that answer. A gesture of a VST 3
//! plugin or an Audio Unit begins and ends on the server's main thread, with or without blocks, so
//! the connection's reader writes it from the edit notices, before it adds each to those a take
//! returns.

use std::sync::atomic::{AtomicBool, Ordering};

use tutti_plugin_types::ParamId;

pub(crate) struct Gestures {
    /// In id order.
    open: Box<[(ParamId, AtomicBool)]>,
}

impl Gestures {
    /// For the parameters `ids`, which are in order.
    pub(crate) fn new(ids: impl Iterator<Item = ParamId>) -> Gestures {
        Gestures {
            open: ids.map(|id| (id, AtomicBool::new(false))).collect(),
        }
    }

    pub(crate) fn set(&self, id: ParamId, open: bool) {
        if let Ok(at) = self.open.binary_search_by_key(&id, |(id, _)| *id) {
            self.open[at].1.store(open, Ordering::Release);
        }
    }

    /// Forgets every gesture. Those still open are said again by the answer to the next block.
    pub(crate) fn clear(&self) {
        for (_, open) in &self.open {
            open.store(false, Ordering::Release);
        }
    }

    pub(crate) fn get(&self, id: ParamId) -> bool {
        self.open
            .binary_search_by_key(&id, |(id, _)| *id)
            .is_ok_and(|at| self.open[at].1.load(Ordering::Acquire))
    }
}
