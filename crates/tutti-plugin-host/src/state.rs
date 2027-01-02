//! Saving and restoring a plugin's state, inactive and active.

use std::collections::BTreeMap;
use tutti_plugin_types::turn_table;
use tutti_plugin_types::{EditKind, Notice};
use tutti_plugin_types::{Error, ParamFlags, ParamId, State, StatePurpose};
use tutti_units::Normalized;

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::param_sender::not_found;
use crate::params::read_only_error;
use crate::{Controller, Plugin};

impl Plugin {
    /// Saves the plugin's state, so that you can store it in a project or a preset. Say which of
    /// the two it is for: a plugin may save them differently.
    ///
    /// [Restore](Self::restore) it later, in this plugin or in a new instance of it.
    ///
    /// The state may lack values that never reached the plugin. Save an inactive plugin after its
    /// deactivation, not with a state from before it: a deactivation can give the plugin values
    /// that such a state lacks, and [`Deactivated::pending`](crate::Deactivated::pending) then no
    /// longer lists them. A save made now has both. Also [take the notices](Self::take_notices)
    /// first, and add any edits your user made in the plugin's window.
    ///
    /// # Errors
    ///
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the CLAP plugin cannot save its state.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin failed to save. A plugin can also fail
    ///   with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// use tutti_plugin_host::StatePurpose;
    ///
    /// let state = plugin.save(StatePurpose::Project)?;
    /// // ... the user changes some settings ...
    /// plugin.restore(&state, StatePurpose::Project)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// A VST 3 plugin with an edit controller has a second state, the controller's, which is saved
    /// too, also when the plugin is one object that is both. The purpose reaches the plugin like
    /// this:
    ///
    /// - CLAP: `state-context`, for a project or for a preset. A plugin without it saves one state
    ///   for both.
    /// - VST 3: the stream's `StateType`, `Project` or `TrackPreset`. A preset needs a state type:
    ///   the SDK's `isProjectState` helper answers "from a preset" only when a state type other
    ///   than `Project` is set.
    /// - Audio Units: `fullStateForDocument` for a project and `fullState` for a preset, each a
    ///   property list. That of a preset is what an `.aupreset` file holds.
    pub fn save(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        self.take_in(false);
        let mut state = each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::save_state(plugin, purpose))?;
        state.pending.clone_from(&self.carried.pending);
        Ok(state)
    }

    /// Restores a state that was saved earlier. Say what the state is for, as for
    /// [`save`](Self::save).
    ///
    /// Use it only with a state of the same plugin. A state from another one is usually not noticed
    /// here, and is given to the plugin.
    ///
    /// The state replaces what your user changed in the plugin's window before this call. Those
    /// edits are still returned by the next [`take_notices`](Self::take_notices), or by the
    /// controller's first one after an activation, but the plugin is not given their values.
    ///
    /// It also replaces the values an inactive plugin had left to be given: those of
    /// [`State::pending`] are kept in their place, and the next activation gives them to the
    /// plugin. [`value`](Self::value) answers them meanwhile. An edit the plugin makes while it
    /// loads the state is reported by the next take and replaced by the pending value of that
    /// parameter, if there is one. If the plugin reports after the load that it changed its values,
    /// its own are the newer, and the pending ones are dropped.
    ///
    /// The values of [`State::pending`] for a parameter the plugin does not have, or one that
    /// only reads, are not kept: they are returned, each with the error
    /// [`Controller::set`](crate::Controller::set) has for it.
    ///
    /// # Errors
    ///
    /// The plugin may have restored a part of the state before it failed.
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the state has a part for an edit
    ///   controller, and this plugin has none, or the bytes are not a state of an Audio Unit.
    ///   Nothing was restored.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the CLAP plugin cannot restore a state.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin did not accept the state. A plugin can
    ///   also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_host::{Controller, Plugin, Processor, State, StatePurpose};
    /// use tutti_plugin_host::Setup;
    ///
    /// fn restore_and_activate(
    ///     mut plugin: Plugin,
    ///     state: &State,
    ///     setup: Setup,
    /// ) -> Result<(Controller, Processor<f32>), Box<dyn std::error::Error>> {
    ///     plugin.restore(state, StatePurpose::Project)?;
    ///     Ok(plugin.activate::<f32>(setup)?)
    /// }
    /// # let _ = restore_and_activate;
    /// ```
    pub fn restore(
        &mut self,
        state: &State,
        purpose: StatePurpose,
    ) -> Result<Vec<(ParamId, Error)>, Error> {
        // Checked first: a state that is refused here changes nothing.
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::check_state(plugin, state))?;
        let told = self.replace_values(|loaded| {
            each_format!(loaded, Loaded(plugin) => FormatPlugin::load_state(plugin, state, purpose))
        })?;
        Ok(self.keep_pending(&state.pending, told))
    }

    /// Keeps the values of `pending` that the plugin can be set to, for the next activation, and
    /// returns the others, each with the error a set of it would have. The edit notices after the
    /// first `told` are of the load.
    fn keep_pending(
        &mut self,
        pending: &[(ParamId, Normalized)],
        told: usize,
    ) -> Vec<(ParamId, Error)> {
        if pending.is_empty() {
            return Vec::new();
        }
        let params = each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::params(plugin));
        let flags: BTreeMap<ParamId, ParamFlags> = params
            .into_iter()
            .flatten()
            .map(|param| (param.id(), param.flags()))
            .collect();
        let mut kept = BTreeMap::new();
        let mut refused = Vec::new();
        for &(id, value) in pending {
            match flags.get(&id) {
                None => refused.push((id, not_found("set", id))),
                Some(flags) if flags.contains(ParamFlags::READ_ONLY) => {
                    refused.push((id, read_only_error("set", id)));
                }
                Some(_) => {
                    kept.insert(id, value);
                }
            }
        }
        // What the plugin edited or reported while it loaded of a value the state has pending
        // is replaced by that one.
        self.edits.values.retain(|(id, _)| !kept.contains_key(id));
        self.edits.taken.retain(|(id, _)| !kept.contains_key(id));
        let mut index = 0;
        self.edits.notices.retain(|notice| {
            index += 1;
            index <= told
                || !matches!(*notice, Notice::Edit { id, kind: EditKind::Value(_) }
                    if kept.contains_key(&id))
        });
        self.carried.pending = kept.into_iter().collect();
        refused
    }
}

impl Controller {
    /// Saves the plugin's state. The plugin can keep playing.
    ///
    /// Values [set](Self::set) on this controller that the plugin has not received yet are in
    /// [`State::pending`]. Values set with [`Processor::set_value`](crate::Processor::set_value)
    /// that wait for a block are not: only the processor has them. [`deactivate`](Self::deactivate)
    /// gives them to a VST 3 plugin, and returns those the plugin did not take in
    /// [`Deactivated::pending`](crate::Deactivated::pending). So what has every value is a
    /// [save](crate::Plugin::save) of the plugin after the deactivation, not this state with
    /// `pending` added to it.
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::save`].
    ///
    /// See [`Controller`] for an example.
    pub fn save(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        // An edit of the user's not read yet is a value the plugin has not taken, and a VST 3 controller saves its own
        // values.
        self.sync_controller();
        // Read before the plugin saves, so that a value taken meanwhile is not in neither.
        let pending = self.pending();
        let mut state = self.binding.save_state(purpose)?;
        state.pending = pending;
        Ok(state)
    }

    /// Restores a state that was saved earlier. The plugin can keep playing.
    ///
    /// The state replaces everything set before: values you set that were still
    /// [pending](Self::pending) are discarded, and the ones in [`State::pending`] are set instead.
    /// [`value`](Self::value) returns the restored values right away.
    ///
    /// Returns the values of [`State::pending`] that could not be set, each with the reason, for
    /// example because the plugin no longer has that parameter. The rest of the state is restored
    /// anyway.
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::restore`]. Values that were pending before are then still pending.
    ///
    /// # Blocks processed meanwhile
    ///
    /// The plugin loads the state while your audio thread may go on processing. A block that starts
    /// during the load takes no value you set, and the values of [`State::pending`] are set one
    /// after another once the load is over. So a block processed during this call may play the old
    /// state, the restored one or a part of each, without all of [`State::pending`].
    ///
    /// To have no block play the state without its values, call
    /// [`Processor::process`](crate::Processor::process) and [`flush`](crate::Processor::flush)
    /// for none from before this call until it has returned. The next block then has the state and
    /// its values, as many as [`Capacity::param_changes`](crate::Capacity::param_changes) has room
    /// for. Or deactivate, restore the inactive plugin and activate it again, as
    /// [`Plugin::restore`] shows.
    ///
    /// # Details
    ///
    /// - If your user is holding a knob in the plugin's window, that edit goes on. Edits made
    ///   before this call are still returned by the next [`take_notices`](Self::take_notices).
    /// - What the plugin itself reports while it loads the state, such as
    ///   [`Notice::StateDirty`](crate::Notice::StateDirty), is in the next `take_notices` too.
    /// - An edit the plugin makes while it loads the state is reported there, and then replaced
    ///   by the value [`State::pending`] has for that parameter, if it has one.
    pub fn restore(
        &mut self,
        state: &State,
        purpose: StatePurpose,
    ) -> Result<Vec<(ParamId, Error)>, Error> {
        let turn = self.inner.sender.turn_table().draw();
        self.restore_at(state, purpose, turn)
    }

    /// [`restore`](Self::restore) as the act of `turn`, which a plugin server's client drew when
    /// it was asked: a value set since is newer than those of the state.
    #[doc(hidden)]
    pub fn restore_at(
        &mut self,
        state: &State,
        purpose: StatePurpose,
        turn: u64,
    ) -> Result<Vec<(ParamId, Error)>, Error> {
        // Edits are read first, so that their values are the state's to replace and their notices are kept, and what
        // a plugin reports late of what it was given is told from them before the load replaces that.
        self.collect_edits();
        self.binding.check_state(state)?;
        // No block that starts during the load gives an earlier value over the restored one, and none gives the
        // state's values before all of them are written.
        let replaced = self.inner.sender.begin_load(turn);
        let loading = self.loading_without_late_values();
        if let Err(error) = self.binding.load_state(state, purpose) {
            self.inner.sender.fail_load(replaced);
            return Err(error);
        }
        let before = self.begin_load(turn);
        self.inner.sender.new_epoch();
        let told = self.inner.edits.len();
        if self.binding.separate_controller() {
            self.follow_controller();
        }
        // What the plugin edited or reported during the load is taken now and not at the next take.
        self.sync_controller();
        // Every parameter's value now comes from the state, whatever the load itself reported.
        // What the plugin said while it loaded of a value the state has pending is not its
        // having that one, which is given to it next.
        for &(id, _) in &state.pending {
            if let Some(slot) = self.inner.sender.slot(id) {
                self.inner.sender.forget_edit(slot);
            }
        }
        self.inner.sender.mark_load(turn);
        let mut index = 0;
        self.inner.edits.retain(|notice| {
            index += 1;
            // The state's pending value stands over what the plugin said of it while it loaded.
            index <= told
                || !matches!(*notice, Notice::Edit { id, kind: EditKind::Value(_) }
                    if state.pending.iter().any(|&(pending, _)| pending == id))
        });
        let of_the_values = turn_table::in_load(turn);
        let refused = state
            .pending
            .iter()
            .filter_map(|&(id, value)| {
                Some((id, self.set_after_load(id, value, of_the_values).err()?))
            })
            .collect();
        self.end_load(turn, before);
        drop(loading);
        Ok(refused)
    }
}
