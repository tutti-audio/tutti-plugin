//! Loading a preset the plugin finds itself, inactive and active.

use tutti_plugin_types::{Error, PresetLocation};

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::{Controller, Plugin};

impl Plugin {
    /// Has a CLAP plugin or an Audio Unit load a preset from its own files, or one built into it.
    ///
    /// `location` says where the preset is, and `key` which one it is in a location that holds
    /// several. A scan of the plugin's presets gives both. The plugin reads the file: you do not
    /// open it.
    ///
    /// A CLAP plugin also reports how it went, in
    /// [`Notice::PresetLoaded`](crate::Notice::PresetLoaded) or
    /// [`Notice::PresetFailed`](crate::Notice::PresetFailed). Read every value you show again after
    /// this call.
    ///
    /// For a `.vstpreset` file of a VST 3 plugin, [restore](Self::restore) the state it holds
    /// instead.
    ///
    /// # Errors
    ///
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): a VST 3 plugin, or a CLAP plugin that
    ///   loads no preset itself.
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the path or the key holds a NUL byte,
    ///   or, on Windows, the path is not valid Unicode, or the file is no preset of an Audio Unit.
    /// - [`NotFound`](crate::ErrorKind::NotFound): the Audio Unit has no preset with this number.
    /// - [`Io`](crate::ErrorKind::Io): the Audio Unit's file could not be read.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin could not load it.
    ///
    /// A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// // A file of the plugin's; `PresetLocation::Plugin` is for a preset built into it.
    /// plugin.load_preset("/presets/pad.fxp", None)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP: `preset-load`.
    /// - Audio Units: a file is an `.aupreset`, with no `key`. One built into the unit is
    ///   [`PresetLocation::Plugin`], and its `key` is its number,
    ///   such as `"3"`.
    pub fn load_preset(
        &mut self,
        location: impl Into<PresetLocation>,
        key: Option<&str>,
    ) -> Result<(), Error> {
        let location = location.into();
        self.replace_values(|loaded| {
            each_format!(loaded, Loaded(plugin) => {
                FormatPlugin::load_preset(plugin, &location, key)
            })
        })?;
        Ok(())
    }
}

impl Controller {
    /// Has the plugin load a preset while it is active, like
    /// [`Plugin::load_preset`](crate::Plugin::load_preset).
    ///
    /// The preset replaces everything set before: values you set that were still
    /// [pending](Self::pending) are discarded. [`value`](Self::value) returns the preset's values
    /// right away.
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::load_preset`](crate::Plugin::load_preset). Values that were pending
    /// before are then still pending.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &mut tutti_plugin_host::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// use tutti_plugin_host::PresetLocation;
    ///
    /// // A preset built into the plugin.
    /// controller.load_preset(PresetLocation::Plugin, Some("warm-pad"))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load_preset(
        &mut self,
        location: impl Into<PresetLocation>,
        key: Option<&str>,
    ) -> Result<(), Error> {
        let turn = self.inner.sender.turn_table().draw();
        self.load_preset_at(location, key, turn)
    }

    /// [`load_preset`](Self::load_preset) as the act of `turn`, which a plugin server's client
    /// drew when it was asked.
    #[doc(hidden)]
    pub fn load_preset_at(
        &mut self,
        location: impl Into<PresetLocation>,
        key: Option<&str>,
        turn: u64,
    ) -> Result<(), Error> {
        let location = location.into();
        // As for a state: what the plugin has said so far is read against what it was given so far.
        self.collect_edits();
        // No block that starts during the load gives an earlier value over the preset's.
        let replaced = self.inner.sender.begin_load(turn);
        let loading = self.loading_without_late_values();
        if let Err(error) = self.binding.load_preset(&location, key) {
            self.inner.sender.fail_load(replaced);
            return Err(error);
        }
        let before = self.begin_load(turn);
        self.inner.sender.new_epoch();
        // A values change the load reported is taken now, as part of the load: not at a take after
        // the values set next.
        self.sync_controller();
        self.inner.sender.mark_load(turn);
        self.end_load(turn, before);
        drop(loading);
        Ok(())
    }
}
