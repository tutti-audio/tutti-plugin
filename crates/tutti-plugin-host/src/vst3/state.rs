//! VST 3's state: the component's stream, which the edit controller is shown too
//! (`setComponentState`), and the controller's own. A plugin whose one object is both has the two
//! states all the same (`vstsinglecomponenteffect.h`). A call the plugin answers `kNotImplemented`
//! is an empty part and no error.

use tutti_plugin_types::{Error, ErrorKind, State, StatePurpose};
use tutti_vst3::{Main, Plugin, PluginState, StateContext, StateType};

use crate::vst3::error_map;

/// The plugin's state calls, whose streams say what the state is for.
fn view<S: Main>(plugin: &mut Plugin<S>, purpose: StatePurpose) -> PluginState<'_, S> {
    let kind = match purpose {
        StatePurpose::Project => StateType::Project,
        StatePurpose::Preset => StateType::TrackPreset,
    };
    plugin.state().in_context(&StateContext::new(kind))
}

pub(crate) fn save<S: Main>(plugin: &mut Plugin<S>, purpose: StatePurpose) -> Result<State, Error> {
    let has_controller = plugin.has_controller();
    let view = view(plugin, purpose);
    let mut component = Vec::new();
    view.save_component(&mut component)
        .map_err(|e| error_map::vst3("save: the component's state was not saved", e))?;
    let mut state = State::new(component);
    if has_controller {
        let mut controller = Vec::new();
        view.save_controller(&mut controller)
            .map_err(|e| error_map::vst3("save: the controller's state was not saved", e))?;
        state.controller = Some(controller);
    }
    Ok(state)
}

pub(crate) fn check<S: Main>(plugin: &mut Plugin<S>, state: &State) -> Result<(), Error> {
    if state.controller.is_some() && !plugin.has_controller() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "restore: the state has a controller's part and the plugin has no edit controller",
        ));
    }
    Ok(())
}

/// The component's part is loaded and then the controller's, so that the controller's has the last
/// word. An empty part calls nothing.
pub(crate) fn load<S: Main>(
    plugin: &mut Plugin<S>,
    state: &State,
    purpose: StatePurpose,
) -> Result<(), Error> {
    let view = view(plugin, purpose);
    view.load_component(state.component.as_slice())
        .map_err(|e| error_map::vst3("restore: the component's state was not loaded", e))?;
    if let Some(controller) = &state.controller {
        view.load_controller(controller.as_slice())
            .map_err(|e| error_map::vst3("restore: the controller's state was not loaded", e))?;
    }
    Ok(())
}
