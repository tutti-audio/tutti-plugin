//! VST 3's state: the component's stream, which the edit controller is shown too (`setComponentState`), and the
//! controller's own, when it is an object of its own. A call the plugin answers `kNotImplemented` is an empty part and
//! no error.

use std::io::{self, Cursor};

use tutti_plugin_types::{Error, ErrorKind, State};
use tutti_vst3::{Main, Plugin};

use crate::vst3::error_map;

pub(crate) fn save<S: Main>(plugin: &mut Plugin<S>) -> Result<State, Error> {
    let separate = plugin.has_separate_controller();
    let view = plugin.state();
    let mut component = Cursor::new(Vec::new());
    view.save_component(&mut component)
        .map_err(|e| error_map::vst3("save: the component's state was not saved", e))?;
    let mut state = State::new(component.into_inner());
    if separate {
        let mut controller = Cursor::new(Vec::new());
        view.save_controller(&mut controller)
            .map_err(|e| error_map::vst3("save: the controller's state was not saved", e))?;
        state.controller = Some(controller.into_inner());
    }
    Ok(state)
}

pub(crate) fn check<S: Main>(plugin: &mut Plugin<S>, state: &State) -> Result<(), Error> {
    if state.controller.is_some() && !plugin.has_separate_controller() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "restore: the state has a controller's part and the plugin has no separate controller",
        ));
    }
    Ok(())
}

/// The component's part is loaded and then the controller's, one call of the binding each, so that the error names the
/// part. An empty part calls nothing.
pub(crate) fn load<S: Main>(plugin: &mut Plugin<S>, state: &State) -> Result<(), Error> {
    let view = plugin.state();
    view.load(&mut state.component.as_slice(), None)
        .map_err(|e| error_map::vst3("restore: the component's state was not loaded", e))?;
    if let Some(controller) = &state.controller {
        view.load(&mut io::empty(), Some(&mut controller.as_slice()))
            .map_err(|e| error_map::vst3("restore: the controller's state was not loaded", e))?;
    }
    Ok(())
}
