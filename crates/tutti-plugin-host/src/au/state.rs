//! The state of an Audio Unit: one property list, the same bytes an `.aupreset` file has.

use tutti_au::{Plugin, State as Activity};
use tutti_plugin_types::{Error, ErrorKind, State, StatePurpose};

use crate::au::error_map;

pub(crate) fn save<S: Activity>(unit: &Plugin<S>, purpose: StatePurpose) -> Result<State, Error> {
    match purpose {
        StatePurpose::Project => unit.full_state_for_document(),
        StatePurpose::Preset => unit.full_state(),
    }
    .map(State::new)
    .map_err(|e| error_map::au("save: the plugin's state was not saved", e))
}

pub(crate) fn check(state: &State) -> Result<(), Error> {
    if state.controller.is_some() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "restore: the state has a controller's part, which an Audio Unit has none of",
        ));
    }
    Ok(())
}

pub(crate) fn load<S: Activity>(
    unit: &mut Plugin<S>,
    state: &State,
    purpose: StatePurpose,
) -> Result<(), Error> {
    if state.component.is_empty() {
        return Ok(());
    }
    match purpose {
        StatePurpose::Project => unit.set_full_state_for_document(&state.component),
        StatePurpose::Preset => unit.set_full_state(&state.component),
    }
    .map_err(|e| error_map::au("restore: the plugin's state was not loaded", e))
}
