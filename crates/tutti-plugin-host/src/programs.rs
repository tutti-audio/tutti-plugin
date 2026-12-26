//! The plugin's programs, inactive and active.

use tutti_plugin_types::{Error, ProgramList};

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::{Controller, Plugin};

impl Plugin {
    /// Returns the programs you can choose among, such as the sounds of a synthesizer, one list for
    /// each parameter that chooses one.
    ///
    /// The list is empty for a plugin with none, and always for a CLAP plugin or an
    /// [Audio Unit](crate::limits): use its presets instead. Read it again after
    /// [`Notice::ProgramsChanged`](crate::Notice::ProgramsChanged).
    ///
    /// To choose a program, activate the plugin and [set](Controller::set) the list's parameter to
    /// the program's value.
    ///
    /// # Errors
    ///
    /// [`Malformed`](crate::ErrorKind::Malformed) if the plugin describes its programs in a way
    /// that makes no sense, such as a list with more programs than its parameter has steps, or more
    /// than 1,048,576 of them. A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// for list in plugin.programs()? {
    ///     for program in list.programs {
    ///         println!("{}: {}", list.name, program.name);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// VST 3: the program list of each unit that has a program change parameter. A unit's list with
    /// no such parameter is left out, as nothing could choose from it.
    pub fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::programs(plugin))
    }
}

impl Controller {
    /// Returns the programs you can choose among, while the plugin is active, like
    /// [`Plugin::programs`](crate::Plugin::programs).
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::programs`](crate::Plugin::programs).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &mut tutti_plugin_host::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// // Choose the second program of the first list.
    /// if let Some(list) = controller.programs()?.first() {
    ///     if let Some(program) = list.programs.get(1) {
    ///         controller.set(list.param, program.value)?;
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        self.binding.programs()
    }
}
