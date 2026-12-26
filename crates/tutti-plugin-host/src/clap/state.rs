//! CLAP's state: one stream the plugin writes and reads, through `clap.state-context` when the
//! plugin has it, which says what the state is for, and `clap.state` otherwise. Both are optional,
//! and a plugin without them has no way to give its state: a save of it is `Unsupported`, since an
//! empty state would tell the app that the plugin was saved.

use tutti_clap::{Main, Plugin, StateContext};
use tutti_plugin_types::{Error, ErrorKind, State, StatePurpose};

use crate::clap::error_map;

fn context(purpose: StatePurpose) -> StateContext {
    match purpose {
        StatePurpose::Project => StateContext::ForProject,
        StatePurpose::Preset => StateContext::ForPreset,
    }
}

pub(crate) fn save<S: Main>(plugin: &mut Plugin<S>, purpose: StatePurpose) -> Result<State, Error> {
    let mut component = Vec::new();
    match plugin.state_context() {
        Some(view) => view.save(&mut component, context(purpose)),
        None => plugin
            .state()
            .ok_or_else(|| no_extension("save"))?
            .save(&mut component),
    }
    .map_err(|e| error_map::clap("save: the plugin's state was not saved", e))?;
    Ok(State::new(component))
}

pub(crate) fn check<S: Main>(plugin: &mut Plugin<S>, state: &State) -> Result<(), Error> {
    if state.controller.is_some() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "restore: the state has a controller's part, which a CLAP plugin has none of",
        ));
    }
    if !state.component.is_empty() && plugin.state_context().is_none() && plugin.state().is_none() {
        return Err(no_extension("restore"));
    }
    Ok(())
}

/// An empty component is nothing to restore, and the plugin is not called.
pub(crate) fn load<S: Main>(
    plugin: &mut Plugin<S>,
    state: &State,
    purpose: StatePurpose,
) -> Result<(), Error> {
    if state.component.is_empty() {
        return Ok(());
    }
    let bytes = state.component.as_slice();
    match plugin.state_context() {
        Some(view) => view.load(bytes, context(purpose)),
        None => plugin
            .state()
            .ok_or_else(|| no_extension("restore"))?
            .load(bytes),
    }
    .map_err(|e| error_map::clap("restore: the plugin's state was not loaded", e))
}

fn no_extension(call: &str) -> Error {
    Error::new(
        ErrorKind::Unsupported,
        format!("{call}: the plugin has no `clap.state`"),
    )
}
