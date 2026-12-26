//! The plugin's pages for a hardware controller, inactive and active.

use tutti_plugin_types::{ControlPage, Error};

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::{Controller, Plugin};

/// How many knobs a page is asked for: what CLAP's pages have.
pub(crate) const KNOBS: usize = 8;

impl Plugin {
    /// Returns the pages of parameters the plugin puts on the eight knobs of a hardware controller.
    ///
    /// The list is empty for a plugin that has none. A CLAP plugin says that they changed with
    /// [`Notice::ControlPagesChanged`](crate::Notice::ControlPagesChanged), and which one to show
    /// with [`Notice::ControlPageSuggested`](crate::Notice::ControlPageSuggested).
    ///
    /// # Errors
    ///
    /// - [`Malformed`](crate::ErrorKind::Malformed): the plugin describes a page in a way that
    ///   makes no sense.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): a VST 3 plugin makes its pages from
    ///   [templates](crate::limits).
    ///
    /// A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// for page in plugin.control_pages()? {
    ///     println!("{}: {:?}", page.name, page.params);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP: the plugin's `remote-controls` pages.
    /// - VST 3: the pages of the plugin's XML for the remote "Generic 8 Cells", or else for "Quick
    ///   Controls 8 Cells". A knob is a cell, and its parameter that of the first control in it.
    /// - Audio Units: one page with no name, of the up to eight parameters the unit finds the most
    ///   important.
    pub fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::control_pages(plugin))
    }
}

impl Controller {
    /// Returns the pages of parameters the plugin puts on the eight knobs of a hardware controller,
    /// while it is active, like [`Plugin::control_pages`].
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::control_pages`].
    pub fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        self.binding.control_pages()
    }
}
