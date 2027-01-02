//! Ending every plugin of a connection without waiting, for a front that lives on. A server that
//! is a process of its own ends with the process instead.

use super::{Plugins, State};
use crate::plugins::active::Active;

impl Plugins {
    /// Ends what can be ended now: closes the editors, has each audio thread stop, and drops each
    /// plugin whose thread has. True once none is left. To be called again until then, with no
    /// plugin on the stack; a thread that stops wakes the main loop.
    ///
    /// A plugin whose audio thread is in a block that does not return, or has panicked, is never
    /// joined and never dropped: nobody can free what that thread has.
    pub(crate) fn end_all(&mut self) -> bool {
        self.pending_loads.clear();
        self.pending_opens.clear();
        self.editors_to_close.clear();
        let ids: Vec<_> = self.plugins.keys().copied().collect();
        for id in ids {
            self.close_editor(id);
            let Some(instance) = self.plugins.get_mut(&id) else {
                continue;
            };
            if let State::Active(active) = &mut instance.state {
                active.stop();
                active.join_if_stopped(&instance.signal);
                // Dropped only once its thread has stopped: a controller's drop waits for a block.
                if active.processor.is_none() {
                    continue;
                }
            }
            if let Some(instance) = self.plugins.remove(&id)
                && let State::Active(active) = instance.state
            {
                Active::close(*active);
            }
        }
        self.plugins.is_empty()
    }

    /// How many plugins have an audio thread that may never give them back: in a block, or gone by
    /// a panic.
    pub(crate) fn stuck(&self) -> usize {
        self.plugins
            .values()
            .filter(|instance| match &instance.state {
                State::Active(active) => active.is_stuck(&instance.signal),
                State::Inactive(_) => false,
            })
            .count()
    }

    /// How many plugins there are.
    pub(crate) fn len(&self) -> usize {
        self.plugins.len()
    }
}
