use std::cell::RefCell;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{EditorSize, Error, InstanceId, ParamInfo, Ports};
use tutti_rt_main_thread::MainThreadMarker;

use crate::editor::Resize;
use crate::error_map;
use crate::{Closed, Failed, Host};

/// A plugin load that has not run: the path of the plugin's file, the id of the plugin in it and the host to load it
/// for.
///
/// The load is the app's to run: [`Load::run`] on the main thread, where both formats want a plugin created. The value
/// is inert and, since the app's answer of [`with_editor_resize`](Load::with_editor_resize) may hold its window, not
/// `Send`; it holds copies, so what it was made from may go. A clone shares that answer.
///
/// The id's format is the format the file is opened as.
///
/// # The path of a database row
///
/// A row of the database gives its [`load_path`](tutti_plugin_db::PluginFile::load_path), not its
/// [`path`](tutti_plugin_db::PluginFile::path). `path` has its links resolved and identifies the row; `load_path` is
/// the path the search found, and a bundle's module is named after it, so a link `Foo.vst3 -> Foo-1.2.vst3` loads
/// through `load_path` alone.
///
/// ```
/// use tutti_plugin_host::tutti_plugin_db::{ClapId, PluginFile, PluginId};
/// use tutti_plugin_host::{Host, Load};
///
/// fn id() -> PluginId {
///     PluginId::Clap(ClapId::new("com.example.plugin".to_owned()).unwrap())
/// }
///
/// // A file the app names itself.
/// let by_path = Load::new("/usr/lib/clap/example.clap", &id(), Host::new("my host", "1.0"));
///
/// // A file a search found.
/// fn by_row(file: &PluginFile) -> Load {
///     Load::new(&file.load_path, &id(), Host::new("my host", "1.0"))
/// }
/// # let _ = (by_path, by_row);
/// ```
#[derive(Clone)]
pub struct Load {
    path: PathBuf,
    id: PluginId,
    host: Host,
    resize: Resize,
}

impl fmt::Debug for Load {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Load")
            .field("path", &self.path)
            .field("id", &self.id)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

impl Load {
    /// The load of plugin `id` of the file at `path`, for `host`.
    pub fn new(path: impl Into<PathBuf>, id: &PluginId, host: Host) -> Load {
        Load {
            path: path.into(),
            id: id.clone(),
            host,
            resize: Rc::new(RefCell::new(|_| false)),
        }
    }

    /// Answers the resizes the plugin's editor asks for; without this every one is refused.
    ///
    /// `resize` runs on the main thread, inside the plugin's call, and answers true when the app's window took the size.
    /// It must not call the plugin; a request made while it runs is answered false. One asked for
    /// from another thread does not reach it and is [`Notice::EditorResize`](tutti_plugin_types::Notice::EditorResize).
    ///
    /// ```
    /// use tutti_plugin_host::Load;
    /// # fn with(load: Load) -> Load {
    /// load.with_editor_resize(|size| {
    ///     // Resize the app's window to `size`.
    ///     size.width <= 4096 && size.height <= 4096
    /// })
    /// # }
    /// ```
    #[must_use]
    pub fn with_editor_resize(mut self, resize: impl FnMut(EditorSize) -> bool + 'static) -> Load {
        self.resize = Rc::new(RefCell::new(resize));
        self
    }

    /// Loads the plugin: opens the library at the path, creates the plugin `id` names and returns it inactive.
    ///
    /// The library stays loaded while the plugin is.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput): the host's name or version holds a NUL byte.
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported): the id's format is one this build does not host
    ///   (its feature is off).
    /// - [`ErrorKind::NotFound`](crate::ErrorKind::NotFound): the library has no plugin of that id (VST 3: the id is not
    ///   a class of its factory), or the library is not a plugin library of the format.
    /// - Otherwise the binding's own kind: [`Io`](crate::ErrorKind::Io) for a library that cannot be opened,
    ///   [`Refused`](crate::ErrorKind::Refused) for a plugin that declined,
    ///   [`Malformed`](crate::ErrorKind::Malformed) for one that broke its format's rules. The reason says `load: ` and
    ///   what the layer was doing, and the binding's error is the cause, not repeated in the reason.
    pub fn run(self, main: MainThreadMarker) -> Result<Plugin, Error> {
        let call = "load";
        match &self.id {
            #[cfg(feature = "clap")]
            PluginId::Clap(id) => {
                crate::clap::load(main, &self.path, id, &self.host, self.resize).map(Plugin::Clap)
            }
            #[cfg(feature = "vst3")]
            PluginId::Vst3(uid) => {
                crate::vst3::load(main, &self.path, uid, &self.host, self.resize).map(Plugin::Vst3)
            }
            #[allow(
                unreachable_patterns,
                reason = "an arm is unreachable only when its format's feature is on"
            )]
            other => Err(error_map::unsupported(call, other.format())),
        }
    }
}

/// A loaded, inactive plugin: one arm per format the build hosts.
///
/// It is `!Send`: a plugin is used on the thread that loaded it, as both formats require.
#[derive(Debug)]
#[non_exhaustive]
pub enum Plugin {
    /// A CLAP plugin.
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Plugin<tutti_clap::Inactive>),
    /// A VST 3 plugin.
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Plugin<tutti_vst3::Inactive>),
}

impl Plugin {
    /// The name of this instance: unique in the process, and the same one the binding gives it.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => InstanceId(plugin.id().get()),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => InstanceId(plugin.id().get()),
        }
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
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => plugin.close().map(Closed::clap).map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Plugin::Clap(plugin),
                    error_map::clap("close: the plugin was not closed", error),
                )
            }),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => plugin.close().map(Closed::vst3).map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Plugin::Vst3(plugin),
                    error_map::vst3("close: the plugin was not closed", error),
                )
            }),
        }
    }

    /// The CLAP plugin, for what only CLAP has; `None` for a plugin of another format.
    #[cfg(feature = "clap")]
    pub fn as_clap(&mut self) -> Option<&mut tutti_clap::Plugin<tutti_clap::Inactive>> {
        match self {
            Plugin::Clap(plugin) => Some(plugin),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(_) => None,
        }
    }

    /// The VST 3 plugin, for what only VST 3 has; `None` for a plugin of another format.
    #[cfg(feature = "vst3")]
    pub fn as_vst3(&mut self) -> Option<&mut tutti_vst3::Plugin<tutti_vst3::Inactive>> {
        match self {
            Plugin::Vst3(plugin) => Some(plugin),
            #[cfg(feature = "clap")]
            Plugin::Clap(_) => None,
        }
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
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => crate::clap::ports(plugin),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::ports(plugin),
        }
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
        Ok(match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => crate::clap::params(plugin),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::params(plugin),
        })
    }

    /// The format of this plugin.
    #[must_use]
    pub fn format(&self) -> Format {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(_) => Format::Clap,
            #[cfg(feature = "vst3")]
            Plugin::Vst3(_) => Format::Vst3,
        }
    }
}
