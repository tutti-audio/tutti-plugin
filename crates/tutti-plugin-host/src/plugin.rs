use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use tutti_plugin_db::Format;
use tutti_plugin_types::{Closed, Error, Failed, Host, InstanceId, ParamInfo, PluginSource, Ports};
use tutti_rt_main_thread::MainThreadMarker;

use crate::editor::Resize;
use crate::format::{FormatPlugin, Loaded, each_format};

/// A loaded, inactive plugin of either format.
///
/// It is `!Send`: a plugin is used on the thread that loaded it, as both formats require.
pub struct Plugin {
    pub(crate) loaded: Loaded,
    /// The app's answer to the resizes the plugin's editor asks for, which an [open](crate::Editor::open_in) sets.
    pub(crate) resize: Resize,
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.loaded.fmt(f)
    }
}

impl Plugin {
    /// Loads a plugin for `host`: opens the library, creates the plugin and returns it inactive.
    ///
    /// `source` is a path, a row of the plugin database, or a [`PluginSource`] that says which plugin of a file with
    /// several. The library stays loaded while the plugin is.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput): no id was given and the file has several plugins, whose ids the reason lists, or
    ///   an extension that says no format; or the host's name or version holds a NUL byte.
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported): the format is one this build does not host (its feature is off).
    /// - [`ErrorKind::NotFound`](crate::ErrorKind::NotFound): the library has no plugin of that id (VST 3: the id is not a class of its factory),
    ///   none at all, or is not a plugin library of the format.
    /// - Otherwise the binding's own kind: [`Io`](crate::ErrorKind::Io) for a library that cannot be opened,
    ///   [`Refused`](crate::ErrorKind::Refused) for a plugin that declined, [`Malformed`](crate::ErrorKind::Malformed) for one that
    ///   broke its format's rules. The reason says `load: ` and what the layer was doing, and the binding's error is the
    ///   cause, not repeated in the reason.
    pub fn load(
        source: impl Into<PluginSource>,
        host: &Host,
        main: MainThreadMarker,
    ) -> Result<Plugin, Error> {
        let source = source.into();
        let resize: Resize = Rc::new(RefCell::new(crate::editor::no_answer()));
        let loaded = Loaded::load(&source, host, Rc::clone(&resize), main)?;
        Ok(Plugin { loaded, resize })
    }

    /// The name of this instance: unique in the process, and the same one the binding gives it.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::instance(plugin))
    }

    /// Ends the plugin: it is destroyed and, when it was the last of its library, the library is unloaded.
    ///
    /// It never waits. [`Closed`] holds what the end of the plugin answered.
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the plugin back: [`ErrorKind::Busy`](crate::ErrorKind::Busy) while another thread holds the
    /// plugin's audio-thread role. Retry later.
    pub fn close(self) -> Result<Closed, Failed<Plugin>> {
        each_format!(self.loaded, Loaded(plugin) => FormatPlugin::close(plugin)).map_err(|failed| {
            failed.map(|loaded| Plugin {
                loaded,
                resize: self.resize,
            })
        })
    }

    /// The CLAP plugin, for what only CLAP has; `None` for a plugin of another format.
    #[cfg(feature = "clap")]
    pub fn as_clap(&mut self) -> Option<&mut tutti_clap::Plugin<tutti_clap::Inactive>> {
        each_format!(&mut self.loaded, Loaded(plugin) => (plugin as &mut dyn Any).downcast_mut())
    }

    /// The VST 3 plugin, for what only VST 3 has; `None` for a plugin of another format.
    #[cfg(feature = "vst3")]
    pub fn as_vst3(&mut self) -> Option<&mut tutti_vst3::Plugin<tutti_vst3::Inactive>> {
        each_format!(&mut self.loaded, Loaded(plugin) => (plugin as &mut dyn Any).downcast_mut())
    }

    /// The ports the plugin declares: audio and event, inputs and outputs apart, each in the order the plugin lists them.
    ///
    /// An index is a position in its own list, as both formats number ports. A port the layer cannot read fails the
    /// call: skipping one would move the index of every port after it. A CLAP audio port is default-active (CLAP has no
    /// flag for it); a VST 3 bus is as the plugin flags it. A channel layout [`ChannelMap`](tutti_buffers::ChannelMap)
    /// has no variant for is `Discrete` with the channel count the plugin declared, and so is a VST 3 bus that gives no
    /// arrangement or one of another count.
    ///
    /// On CLAP, reading the audio ports passes the binding's bind point: what a plugin must be given before it is used
    /// (`set_bound_value` of the binding, which ARA's bind goes through) is given before this call.
    /// [`activate`](Self::activate) reads the ports too.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Malformed`](crate::ErrorKind::Malformed) (or the binding's kind) when a port or bus cannot be read
    /// or contradicts itself: a count past what a port holds, a CLAP port with `CLAP_INVALID_ID`. The reason says
    /// `ports: ` and which port.
    pub fn ports(&mut self) -> Result<Ports, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::ports(plugin))
    }

    /// The parameters the plugin declares: one item per declared parameter, in the order the plugin lists them, so an
    /// item's index is the parameter's position.
    ///
    /// A parameter is named by its [`ParamId`](tutti_plugin_types::ParamId), never by its position. One the layer cannot
    /// read is an `Err` in its place, saying why, and the others are still read: a CLAP stepped parameter whose ends
    /// are not integers, a range that is no range, a default outside it, an id an earlier parameter has, a VST 3
    /// parameter with a negative step count or in a unit that has no path to the root (not listed, or its parents do
    /// not lead there).
    ///
    /// CLAP gives the range and the default in plain values and the module path as the group. VST 3 gives the range as
    /// what the controller answers for the normalized values 0 and 1 (the lesser first), the
    /// default as its plain value at the declared normalized default (the start of the range when none), and the group as
    /// the names of the unit chain from the root's child to the parameter's unit. A stepped range's steps are CLAP's
    /// `max - min` (between integer ends) and VST 3's `stepCount`, never derived from a conversion.
    ///
    /// # Errors
    ///
    /// The outer `Err` says the parameters could not be listed at all. None in process: a plugin with no parameters
    /// has an empty list. The out-of-process twin's call can fail, with the same type.
    pub fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        Ok(each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::params(plugin)))
    }

    /// The format of this plugin.
    #[must_use]
    pub fn format(&self) -> Format {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::format(plugin))
    }
}
