//! Taking the place of another plugin.

use tutti_param::ParamId;
use tutti_plugin_db::PluginId;
use tutti_plugin_types::{Error, ErrorKind};

use crate::Plugin;
use crate::format::{FormatPlugin, Loaded, each_format};

impl Plugin {
    /// Returns the parameter of this plugin that does what `param` did in the plugin `replaced`, or
    /// `None` if it has no such parameter.
    ///
    /// Use it when a project's plugin is not installed and your user opens the project with one
    /// that replaces it, which `Database::replacements` of `tutti-plugin-db` finds.
    /// [Restore](Self::restore) the old plugin's state in the new one unchanged, and ask this for
    /// each parameter your project automates.
    ///
    /// # Errors
    ///
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin does not say. That is so for
    ///   many VST 3 plugins, and for every CLAP plugin and Audio Unit.
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): `replaced` is no VST 3 plugin.
    ///
    /// A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::tutti_param::ParamId;
    ///
    /// # fn example(
    /// #     plugin: &mut tutti_plugin_host::Plugin,
    /// #     old_plugin: &tutti_plugin_host::tutti_plugin_db::PluginId,
    /// #     old_state: &tutti_plugin_host::State,
    /// #     automated: &mut Vec<ParamId>,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// plugin.restore(old_state, tutti_plugin_host::StatePurpose::Project)?;
    /// for param in automated {
    ///     if let Some(new) = plugin.compatible_param(old_plugin, *param)? {
    ///         *param = new;
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// VST 3: `IRemapParamID::getCompatibleParamID`.
    pub fn compatible_param(
        &mut self,
        replaced: &PluginId,
        param: ParamId,
    ) -> Result<Option<ParamId>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => {
            FormatPlugin::compatible_param(plugin, replaced, param)
        })
    }
}

/// The error of a plugin that does not say which parameter replaces another plugin's.
pub(crate) fn not_said() -> Error {
    Error::new(
        ErrorKind::Unsupported,
        "compatible_param: the plugin does not say which parameters replace another plugin's",
    )
}
