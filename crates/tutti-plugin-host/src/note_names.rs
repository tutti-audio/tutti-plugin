//! The plugin's names for notes, inactive and active.

use tutti_plugin_types::{Error, NoteName};

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::{Controller, Plugin};

impl Plugin {
    /// Returns the names the plugin gives to notes, such as the drums of a drum machine. Show them
    /// in your piano roll.
    ///
    /// The list is empty for a plugin that names none, and
    /// [always for an Audio Unit](crate::limits). Read it again after
    /// [`Notice::NoteNamesChanged`](crate::Notice::NoteNamesChanged).
    ///
    /// # Errors
    ///
    /// [`Malformed`](crate::ErrorKind::Malformed) if the plugin describes a name in a way that
    /// makes no sense. A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// for note in plugin.note_names()? {
    ///     println!("{:?}: {}", note.key, note.name);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP: the plugin's `note-name` list, in its order.
    /// - VST 3: the pitch names of the units' programs: of a unit's one program, or of the one
    ///   selected now, which its program change parameter says.
    ///
    ///   They are for the ports and channels
    ///   that the plugin says lead to the unit, and, for the root unit with no such channel, for
    ///   every one. Some pitch names are [left out](crate::limits).
    ///
    ///   Choosing another program raises
    ///   no notice: read the names again after you do, or after your user did in the plugin's
    ///   window. The program is the one the plugin's edit controller has, which is told of a value
    ///   you [set](crate::Controller::set) at once, and of one you
    ///   [push](crate::Processor::push_param) to a block after the block has run.
    pub fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::note_names(plugin))
    }
}

impl Controller {
    /// Returns the names the plugin gives to notes, while it is active, like
    /// [`Plugin::note_names`](crate::Plugin::note_names).
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::note_names`](crate::Plugin::note_names).
    pub fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        self.binding.note_names()
    }
}
