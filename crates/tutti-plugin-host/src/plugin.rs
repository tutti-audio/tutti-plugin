use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{Closed, Error, Failed, Host, InstanceId, ParamInfo, PluginSource, Ports};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_units::Losses;

use crate::editor::Resize;
use crate::format::{FormatPlugin, Loaded, each_format};
use crate::menu::Menus;

/// The number of the next instance. Each format's crate counts its own plugins, so their ids can be equal.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// A loaded CLAP or VST 3 plugin that is not playing yet.
///
/// [Load](Self::load) a plugin, look at its [ports](Self::ports) and [parameters](Self::params), then
/// [activate](Self::activate) it to play audio.
///
/// A plugin must stay on the thread that loaded it, so this type is not `Send`.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_host::{MainThreadMarker, Plugin};
/// use tutti_plugin_host::Host;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
/// let host = Host::new("my app", "1.0");
/// let mut plugin = Plugin::load("Synth.clap", &host, main_thread)?;
///
/// let ports = plugin.ports()?;
/// println!("{} audio outputs", ports.audio_outputs.len());
/// # Ok(())
/// # }
/// ```
pub struct Plugin {
    pub(crate) loaded: Loaded,
    pub(crate) instance: InstanceId,
    /// The notices dropped for want of room since the plugin was loaded, which an activation's counts go on from.
    pub(crate) notices_lost: Losses,
    /// The app's answer to the resizes the plugin's editor asks for, which an [open](crate::Editor::open_in) sets.
    pub(crate) resize: Resize,
    /// The plugin's context menus, which its binding's host hears of.
    pub(crate) menus: Menus,
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.loaded.fmt(f)
    }
}

impl Plugin {
    /// Loads a plugin from a file.
    ///
    /// `source` is usually the path of a `.clap` or `.vst3` file. Some files hold several plugins: use
    /// [`PluginSource::with_id`] to say which one you want. A plugin found by a scan can be passed directly.
    ///
    /// `host` tells the plugin the name and version of your app.
    ///
    /// # Errors
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the file holds several plugins and `source` does not say
    ///   which (the message lists their ids), the file name is not one of a known format, or the host's name or version
    ///   contains a NUL byte.
    /// - [`NotFound`](crate::ErrorKind::NotFound): the file is not a plugin, or has no plugin with that id.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): this build does not include the plugin's format.
    /// - [`Io`](crate::ErrorKind::Io): the file could not be opened.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin did not want to load.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the plugin broke the rules of its format.
    ///
    /// A plugin can also fail with another kind. If the format's own error is the cause, it is the
    /// [source](std::error::Error::source) of this one.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{MainThreadMarker, Plugin};
    /// use tutti_plugin_host::Host;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
    /// let plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load(
        source: impl Into<PluginSource>,
        host: &Host,
        main: MainThreadMarker,
    ) -> Result<Plugin, Error> {
        let source = source.into();
        let resize: Resize = Rc::new(RefCell::new(crate::editor::no_answer()));
        let menus = Menus::default();
        let loaded = Loaded::load(&source, host, Rc::clone(&resize), menus.clone(), main)?;
        Ok(Plugin {
            loaded,
            instance: InstanceId(NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed)),
            notices_lost: Losses::ZERO,
            resize,
            menus,
        })
    }

    /// Returns the id of this instance.
    ///
    /// Two plugins loaded in this process never have the same id, even if they come from the same file.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.instance
    }

    /// Closes the plugin and frees its resources.
    ///
    /// This never waits. Dropping the plugin closes it too, but `close` also returns the last messages the plugin
    /// logged.
    ///
    /// # Errors
    ///
    /// [`Busy`](crate::ErrorKind::Busy) if another thread is using the plugin at this moment. The error holds the
    /// plugin, so you can try again.
    pub fn close(self) -> Result<Closed, Failed<Plugin>> {
        each_format!(self.loaded, Loaded(plugin) => FormatPlugin::close(plugin)).map_err(|failed| {
            failed.map(|loaded| Plugin {
                loaded,
                instance: self.instance,
                notices_lost: self.notices_lost,
                resize: self.resize,
                menus: self.menus,
            })
        })
    }

    /// Returns the underlying CLAP plugin, or `None` if this is not a CLAP plugin.
    ///
    /// Use it for features that only CLAP has.
    #[cfg(feature = "clap")]
    pub fn as_clap_mut(&mut self) -> Option<&mut tutti_clap::Plugin<tutti_clap::Inactive>> {
        each_format!(&mut self.loaded, Loaded(plugin) => (plugin as &mut dyn Any).downcast_mut())
    }

    /// Returns the underlying VST 3 plugin, or `None` if this is not a VST 3 plugin.
    ///
    /// Use it for features that only VST 3 has.
    #[cfg(feature = "vst3")]
    pub fn as_vst3_mut(&mut self) -> Option<&mut tutti_vst3::Plugin<tutti_vst3::Inactive>> {
        each_format!(&mut self.loaded, Loaded(plugin) => (plugin as &mut dyn Any).downcast_mut())
    }

    /// Returns the plugin's audio and event ports.
    ///
    /// Inputs and outputs are separate lists, in the plugin's own order. A port is identified by its index in its list.
    ///
    /// # Errors
    ///
    /// [`Malformed`](crate::ErrorKind::Malformed) if the plugin describes a port in a way that makes no sense. The
    /// message says which port. The whole call fails, because leaving out one port would change the index of the ones
    /// after it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// for port in &plugin.ports()?.audio_outputs {
    ///     println!("{}: {:?}", port.name, port.channels);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP does not say which audio ports are on by default, so all of them are. VST 3 does, and its answer is used.
    /// - A channel arrangement with no variant in [`ChannelMap`](tutti_buffers::ChannelMap) is reported as `Discrete`
    ///   with the number of channels the plugin gave.
    /// - If you set values on the CLAP plugin that must come before anything else (`set_bound_value`), do so before
    ///   this call. [`activate`](Self::activate) reads the ports too.
    pub fn ports(&mut self) -> Result<Ports, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::ports(plugin))
    }

    /// Returns the plugin's parameters, in the plugin's own order.
    ///
    /// Always refer to a parameter by its [`ParamId`](crate::ParamId), not by its position in this list.
    ///
    /// If one parameter cannot be read, its place in the list holds the error and the others are still returned.
    ///
    /// # Errors
    ///
    /// The outer error is for a list that could not be read at all. That does not happen with a plugin in this process;
    /// it can with a plugin in a server, and the return type is the same there.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// for param in plugin.params()? {
    ///     match param {
    ///         Ok(param) => println!("{:?}: {}", param.id(), param.name()),
    ///         Err(error) => println!("skipped a parameter: {error}"),
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - A parameter is an error if its range is invalid, its default is outside the range, or its id was already used.
    ///   So is a stepped CLAP parameter whose range does not start and end on whole numbers, and a VST 3 parameter with
    ///   a negative step count or in a group that does not exist.
    /// - The range of a VST 3 parameter is what the plugin answers for the normalized values 0 and 1, the smaller
    ///   first.
    /// - The number of steps is `max - min` for CLAP and `stepCount` for VST 3.
    /// - The group is the module path for CLAP, and the names of the units the parameter is in for VST 3.
    pub fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        Ok(each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::params(plugin)))
    }

    /// Returns whether this is a CLAP or a VST 3 plugin.
    #[must_use]
    pub fn format(&self) -> Format {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::format(plugin))
    }

    /// Returns which plugin this is: the id a scan lists it under and [`PluginSource::with_id`] loads it by.
    ///
    /// [`id`](Self::id) is the id of this instance, which two instances of one plugin do not share.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Plugin, PluginSource};
    ///
    /// # fn example(plugin: Plugin) {
    /// // Store this with the plugin's state, to load it again.
    /// let id = plugin.plugin_id();
    /// println!("{} is {id}", plugin.name());
    /// let again = PluginSource::new("/path/to/plugin.clap").with_id(id);
    /// # let _ = again;
    /// # }
    /// ```
    #[must_use]
    pub fn plugin_id(&self) -> PluginId {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::plugin_id(plugin))
    }

    /// Returns the plugin's own name.
    #[must_use]
    pub fn name(&self) -> &str {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::name(plugin))
    }
}
