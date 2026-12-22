//! Saving and restoring a plugin's state, inactive and active.

use tutti_plugin_types::{Error, ParamId, State};

use crate::{Controller, Plugin};

impl Plugin {
    /// Saves the plugin's state: CLAP's `clap.state` stream; VST 3's component state and, when the edit controller is
    /// an object of its own, the controller's.
    ///
    /// [`State::unapplied`] is empty, and the bytes need not hold every value: one set on an activation that the plugin
    /// had not taken when it was deactivated is in [`Deactivated::unapplied`](crate::Deactivated::unapplied), which the
    /// app puts in the state it saves ([`Controller::deactivate`] shows it). So is, for VST 3, a value the user edited
    /// while the plugin was inactive: [take the notices](Self::take_notices) before a save.
    ///
    /// A VST 3 part the plugin does not implement is empty.
    ///
    /// The contexts a state is saved for (a project, a preset, a duplicate) are not the layer's: `as_clap` (the
    /// binding's `state_context`) and `as_vst3` (its `state().in_context`) reach them.
    ///
    /// # Errors
    ///
    /// The reason says `save: ` and, for VST 3, which part was not saved.
    ///
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported): a CLAP plugin without `clap.state`.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused), or the binding's kind: the plugin did not save.
    pub fn save(&mut self) -> Result<State, Error> {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => crate::clap::save_state(plugin),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::save_state(plugin),
        }
    }

    /// Gives the plugin the bytes of `state`, which its activation then reads: CLAP's `load`; VST 3's component
    /// `setState`, the controller's `setComponentState` with the same bytes and then its `setState`. An empty part is
    /// nothing to restore and calls nothing.
    ///
    /// There is no processor to give [`State::unapplied`] to: the app [sets](Controller::set) those values once the
    /// plugin is active.
    ///
    /// ```
    /// use tutti_plugin_host::{Controller, Plugin, Processor};
    /// use tutti_plugin_types::{Setup, State};
    ///
    /// fn restore_and_activate(
    ///     mut plugin: Plugin,
    ///     state: &State,
    ///     setup: Setup,
    /// ) -> Result<(Controller, Processor<f32>), Box<dyn std::error::Error>> {
    ///     plugin.restore(state)?;
    ///     let (mut controller, processor) = plugin
    ///         .activate::<f32>(setup)
    ///         .map_err(|failed| failed.into_parts().1)?;
    ///     for &(id, value) in &state.unapplied {
    ///         controller.set(id, value)?;
    ///     }
    ///     Ok((controller, processor))
    /// }
    /// # let _ = restore_and_activate;
    /// ```
    ///
    /// # Errors
    ///
    /// The reason says `restore: ` and, for VST 3, which part.
    ///
    /// - [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput), and the plugin is not called: `state` has a
    ///   controller's part and the plugin is CLAP, or a VST 3 plugin without a separate controller.
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported): a CLAP plugin without `clap.state`, given a
    ///   component that is not empty.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused), or the binding's kind: the plugin did not take a part. The
    ///   first call to fail ends the load, so the plugin may have taken what came before it.
    pub fn restore(&mut self, state: &State) -> Result<(), Error> {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => crate::clap::check_state(plugin, state)
                .and_then(|()| crate::clap::load_state(plugin, state)),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::check_state(plugin, state)
                .and_then(|()| crate::vst3::load_state(plugin, state)),
        }
    }
}

impl Controller {
    /// Saves the state of the active plugin, as [`Plugin::save`] does, while blocks may run. A VST 3 edit controller is
    /// first told the values of the last blocks. [`State::unapplied`] holds
    /// the values [`unapplied`](Self::unapplied) listed before the plugin saved: one a block or flush takes during the
    /// save may be in both.
    ///
    /// # Errors
    ///
    /// As [`Plugin::save`].
    pub fn save(&mut self) -> Result<State, Error> {
        // An edit of the user's not read yet is a value the plugin has not taken, and a VST 3 controller saves its own
        // values.
        self.catch_up();
        // Read before the plugin saves, so that a value taken meanwhile is not in neither.
        let unapplied = self.unapplied().collect();
        let mut state = self.binding.save_state()?;
        state.unapplied = unapplied;
        Ok(state)
    }

    /// Restores `state` into the active plugin, as [`Plugin::restore`] does, while blocks may run; then
    /// [`State::unapplied`] is [set](Self::set) again.
    ///
    /// The state replaces what came before it:
    ///
    /// - A value set, or edited by the plugin's user, before this call is no longer unapplied and no block or flush
    ///   that starts after the call began gives it to the plugin, one that was waiting for room included. One already
    ///   running may still give it. The edits' notices are still returned by the next
    ///   [`take_notices`](Self::take_notices).
    /// - [`value`](Self::value) answers the restored value at once.
    /// - VST 3: what earlier blocks gave the plugin or the plugin wrote is not told to the edit controller, and the
    ///   processor is told the controller's values, so that the point before the next change carries the restored one.
    /// - A CLAP gesture that is open stays open: it is the user's, and its end still comes.
    ///
    /// Returns the values of [`State::unapplied`] that [`set`](Self::set) refused (an id the plugin does not have, a
    /// read-only parameter), each with the refusal. The rest of the state is restored all the same.
    ///
    /// Restoring raises no notice of the layer's. What the plugin raises while it loads, a changed state among it, is
    /// in the next take.
    ///
    /// # Errors
    ///
    /// As [`Plugin::restore`]. The values waiting before the call are then still wanted, and nothing of
    /// [`State::unapplied`] is set. The plugin may have taken the parts before the one it refused.
    pub fn restore(&mut self, state: &State) -> Result<Vec<(ParamId, Error)>, Error> {
        // Edits are read first, so that their values are the state's to replace and their notices are kept.
        if self.binding.carries_edits() {
            self.collect_edits();
        }
        self.binding.check_state(state)?;
        // Ended before the load, so that no block that starts during it gives an earlier value over the restored one.
        let waiting = self.parts.wanted.new_epoch();
        if let Err(error) = self.binding.load_state(state) {
            for (slot, value) in waiting {
                self.parts.wanted.store(slot, value);
            }
            return Err(error);
        }
        #[cfg(feature = "vst3")]
        if self.binding.value_follows_set() {
            self.follow_controller();
        }
        let refused = state
            .unapplied
            .iter()
            .filter_map(|&(id, value)| Some((id, self.set(id, value).err()?)))
            .collect();
        Ok(refused)
    }
}
