//! The plugin's ready-made port configurations.

use tutti_plugin_types::{Error, PortConfig, PortConfigId};

use crate::Plugin;
use crate::format::{FormatPlugin, Loaded, each_format};

impl Plugin {
    /// Returns the port configurations the plugin offers, in the plugin's own order. A
    /// configuration can change how many audio ports the plugin has, which a
    /// [`Layout`](crate::Layout) cannot.
    ///
    /// The list is empty for a plugin that offers none.
    ///
    /// # Errors
    ///
    /// [`Malformed`](crate::ErrorKind::Malformed) if the plugin describes a configuration in a way
    /// that makes no sense. A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::Layout;
    ///
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// let configs = plugin.port_configs()?;
    /// if let Some(most) = configs.iter().max_by_key(|config| config.audio_outputs) {
    ///     plugin.select_port_config(most.id)?;
    /// }
    /// // Read the ports after selecting, and activate with a layout made from them.
    /// let layout = Layout::default_for(&plugin.ports()?);
    /// # let _ = layout;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP: the plugin's `audio-ports-config` list.
    /// - VST 3 has no such list, so it is always empty, as for an [Audio Unit](crate::limits).
    pub fn port_configs(&mut self) -> Result<Vec<PortConfig>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::port_configs(plugin))
    }

    /// Returns the configuration the plugin's ports are in.
    ///
    /// It is `None` when the plugin does not say, or when its ports are as none of its
    /// configurations.
    ///
    /// # Errors
    ///
    /// A plugin can fail with any kind.
    ///
    /// # Format details
    ///
    /// - CLAP: what `audio-ports-config-info` says. A plugin without that optional extension does
    ///   not say.
    /// - VST 3 has no configurations, so it is always `None`, as for an Audio Unit.
    pub fn current_port_config(&mut self) -> Result<Option<PortConfigId>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::current_port_config(plugin))
    }

    /// Changes the plugin's audio ports to those of one of its
    /// [configurations](Self::port_configs).
    ///
    /// Read [`ports`](Self::ports) again afterwards, and make the [`Layout`](crate::Layout) you
    /// activate with from those. An activation with such a layout keeps the configuration.
    ///
    /// # Errors
    ///
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin does not select it, as for an id it
    ///   does not have.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin has no port configurations, as
    ///   no VST 3 plugin or Audio Unit has.
    ///
    /// See [`Self::port_configs`](Self::port_configs) for an example.
    pub fn select_port_config(&mut self, id: PortConfigId) -> Result<(), Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::select_port_config(plugin, id))
    }
}
