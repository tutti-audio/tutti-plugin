//! Showing in the plugin's window what the app does with a parameter.

use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{AutomationState, ControlMapping, Error, ErrorKind, ParamId};

use crate::Controller;

impl Controller {
    /// Tells the plugin what your app does with the automation of a parameter, to show in its
    /// window. A `color` is the one to show it in.
    ///
    /// Call it when it changes. The plugin does not save it, and may forget it when it is
    /// deactivated: say it again after you activate the plugin.
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin does not show automation. No
    ///   Audio Unit does.
    /// - [`Refused`](crate::ErrorKind::Refused): the VST 3 plugin did not accept it. A plugin can
    ///   also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{AutomationState, Controller, ParamId};
    ///
    /// # fn example(controller: &mut Controller, id: ParamId) -> Result<(), Box<dyn std::error::Error>> {
    /// controller.show_automation(id, AutomationState::Playing, None)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP: `param-indication`, for the one parameter.
    /// - VST 3: `IAutomationState`, which is for the whole plugin and has no colour. The plugin is
    ///   told that your app reads automation while a parameter is
    ///   [`Playing`](AutomationState::Playing), and that it writes automation while one is
    ///   [`Recording`](AutomationState::Recording).
    pub fn show_automation(
        &mut self,
        id: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    ) -> Result<(), Error> {
        self.inner.sender.find("show_automation", id)?;
        self.binding.show_automation(id, state, color)
    }

    /// Tells the plugin which knob of a hardware controller changes a parameter, to show in its
    /// window. `None` is no knob.
    ///
    /// Call it when it changes. The plugin does not save it.
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin does not show it. Only a CLAP
    ///   plugin can.
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): a text holds a NUL byte.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{ControlMapping, Controller, ParamId};
    ///
    /// # fn example(controller: &mut Controller, id: ParamId) -> Result<(), Box<dyn std::error::Error>> {
    /// let knob = ControlMapping {
    ///     label: Some("K3".into()),
    ///     ..ControlMapping::default()
    /// };
    /// controller.show_mapping(id, Some(&knob))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn show_mapping(
        &mut self,
        id: ParamId,
        mapping: Option<&ControlMapping>,
    ) -> Result<(), Error> {
        self.inner.sender.find("show_mapping", id)?;
        self.binding.show_mapping(id, mapping)
    }
}

/// The error of a plugin that does not show what `call` tells.
pub(crate) fn not_shown(call: &str) -> Error {
    Error::new(
        ErrorKind::Unsupported,
        format!("{call}: the plugin does not show it"),
    )
}
