//! Ending every plugin of a connection without waiting, for a front that lives on. A server that
//! is a process of its own ends with the process instead.

use std::time::Duration;

use super::{Plugins, State};
use crate::plugins::active::Active;

/// A block that has lasted this long is taken to be hung: no block of a plugin that works comes
/// near it.
const HUNG_AFTER: Duration = Duration::from_secs(5);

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
                active.stop(&instance.signal);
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

    /// How many plugins have an audio thread that may never give them back: in a block for
    /// [`HUNG_AFTER`], or gone by a panic.
    pub(crate) fn leaked(&self) -> usize {
        self.plugins
            .values()
            .filter(|instance| match &instance.state {
                State::Active(active) => active.is_leaked(&instance.signal, HUNG_AFTER),
                State::Inactive(_) => false,
            })
            .count()
    }

    #[cfg(target_os = "macos")]
    /// What is here and what still waits, in words, for a trial that gives up on an answer.
    pub(crate) fn describe(&mut self) -> String {
        let loading: Vec<_> = self.pending_loads.iter().map(|l| (l.call, l.id)).collect();
        let opening: Vec<_> = self.pending_opens.iter().map(|o| o.describe()).collect();
        let mut instances: Vec<_> = self
            .plugins
            .iter_mut()
            .map(|(id, instance)| (*id, instance.describe()))
            .collect();
        instances.sort_by_key(|(id, _)| id.0);
        format!(
            "calls with no answer {:?}; loading (call, plugin) {loading:?}; opening (call, plugin, for) \
             {opening:?}; editors to close {:?}; plugins {instances:?}",
            self.unanswered, self.editors_to_close,
        )
    }

    /// How many plugins there are.
    pub(crate) fn len(&self) -> usize {
        self.plugins.len()
    }
}
