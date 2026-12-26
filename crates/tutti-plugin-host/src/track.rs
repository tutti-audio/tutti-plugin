//! The track the plugin is on, inactive and active.

use tutti_plugin_types::{Error, TrackInfo};

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::{Controller, Plugin};

impl Plugin {
    /// Tells the plugin the name and colour of the track it is on.
    ///
    /// Call it when you load the plugin and whenever the track is renamed or recoloured. The plugin
    /// keeps what you set when you activate and deactivate it. A plugin that has no use for a track
    /// ignores this, and that is not an error.
    ///
    /// # Errors
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the name holds a NUL byte, or, for a
    ///   CLAP plugin, is 256 bytes or more. The plugin keeps what it had.
    /// - [`Refused`](crate::ErrorKind::Refused): the VST 3 plugin did not accept it. A plugin can
    ///   also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::TrackInfo;
    ///
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// let track = TrackInfo {
    ///     name: Some("Drums".into()),
    ///     color: None,
    /// };
    /// plugin.set_track(&track)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - Each call replaces the one before. A CLAP plugin then sees no name or colour for a `None`.
    ///   A VST 3 plugin is not sent it, and may keep the one it had.
    /// - An Audio Unit is told the name alone.
    /// - CLAP's track also says what kind of track it is and how many channels it has, and VST 3's
    ///   channel context has an index and more. Set those with `as_clap_mut` or `as_vst3_mut`,
    ///   which this call then replaces.
    pub fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::set_track(plugin, track))
    }
}

impl Controller {
    /// Tells the plugin the name and colour of the track it is on, while it is active.
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::set_track`].
    ///
    /// See [`Plugin::set_track`] for an example.
    pub fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        self.binding.set_track(track)
    }
}
