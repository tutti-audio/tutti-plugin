use tutti_plugin_db::{Format, PluginFile, PluginId};
use tutti_plugin_types::{Error, ErrorKind, InstanceId, ParamInfo, Ports};
use tutti_rt_main_thread::MainThreadMarker;

use crate::error_map;
use crate::{Failed, Host};

/// A plugin load that has not run: the file, the id of the plugin in it and the host to load it for.
///
/// The load is the app's to run: [`Load::run`] on the main thread, where both formats want a plugin created. The value
/// is inert and `Send`; it holds copies, so the file and the id it was made from may go.
///
/// ```
/// use tutti_plugin_db::{ClapId, PluginFile, PluginId};
/// use tutti_plugin_host::{Host, Load};
///
/// fn load_value(file: &PluginFile) -> Load {
///     let id = PluginId::Clap(ClapId::new("com.example.plugin".to_owned()).unwrap());
///     Load::new(file, &id, Host::new("my host", "1.0"))
/// }
/// # let _ = load_value;
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(
    not(any(feature = "clap", feature = "vst3")),
    allow(dead_code, reason = "no format is on, so no load reads the host")
)]
pub struct Load {
    file: PluginFile,
    id: PluginId,
    host: Host,
}

impl Load {
    /// The load of plugin `id` of `file`, for `host`.
    pub fn new(file: &PluginFile, id: &PluginId, host: Host) -> Load {
        Load {
            file: file.clone(),
            id: id.clone(),
            host,
        }
    }

    /// Loads the plugin: opens the file's library, creates the plugin `id` names and returns it inactive.
    ///
    /// The file's library is opened from [`PluginFile::load_path`] and stays loaded while the plugin is.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the file is of one format and the id of another, or the host's name or version
    ///   holds a NUL byte.
    /// - [`ErrorKind::Unsupported`]: the id's format is one this build does not host (its feature is off).
    /// - [`ErrorKind::NotFound`]: the library has no plugin of that id (VST 3: the id is not a class of its factory), or
    ///   the library is not a plugin library of the format.
    /// - Otherwise the binding's own kind: [`Io`](ErrorKind::Io) for a library that cannot be opened,
    ///   [`Refused`](ErrorKind::Refused) for a plugin that declined, [`Malformed`](ErrorKind::Malformed) for one that
    ///   broke its format's rules. The reason says `load: ` and what the layer was doing, and the binding's error is the cause, not repeated in the reason.
    pub fn run(self, main: MainThreadMarker) -> Result<Plugin, Error> {
        let call = "load";
        if self.file.format != self.id.format() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "{call}: the file is a {} file and the id is a {} id",
                    self.file.format,
                    self.id.format()
                ),
            ));
        }
        match &self.id {
            #[cfg(feature = "clap")]
            PluginId::Clap(id) => {
                crate::clap::load(main, &self.file, id, &self.host).map(Plugin::from_clap)
            }
            #[cfg(feature = "vst3")]
            PluginId::Vst3(uid) => {
                crate::vst3::load(main, &self.file, uid, &self.host).map(Plugin::from_vst3)
            }
            #[allow(
                unreachable_patterns,
                reason = "an arm is unreachable only when its format's feature is on"
            )]
            other => {
                let _ = main;
                Err(error_map::unsupported(call, other.format()))
            }
        }
    }
}

/// A loaded, inactive plugin: one arm per format the build hosts.
///
/// With neither feature on the enum has no value, so no load succeeds. It is `!Send`: a plugin is used on the thread
/// that loaded it, as both formats require.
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
    #[cfg(feature = "clap")]
    pub(crate) fn from_clap(plugin: tutti_clap::Plugin<tutti_clap::Inactive>) -> Plugin {
        Plugin::Clap(plugin)
    }

    #[cfg(feature = "vst3")]
    pub(crate) fn from_vst3(plugin: tutti_vst3::Plugin<tutti_vst3::Inactive>) -> Plugin {
        Plugin::Vst3(plugin)
    }

    /// The name of this instance: unique in the process, and the same one the binding gives it.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => InstanceId(plugin.id().get()),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => InstanceId(plugin.id().get()),
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            _ => match *self {},
        }
    }

    /// Ends the plugin: it is destroyed and, when it was the last of its library, the library is unloaded.
    ///
    /// It never waits.
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the plugin back: [`ErrorKind::Busy`] while another thread holds the plugin's audio-thread
    /// role. Retry later.
    pub fn close(self) -> Result<(), Failed<Plugin>> {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => plugin.close().map(drop).map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Plugin::Clap(plugin),
                    error_map::clap("close: the plugin was not closed", error),
                )
            }),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => plugin.close().map(drop).map_err(|failed| {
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
    /// # Errors
    ///
    /// [`ErrorKind::Malformed`] (or the binding's kind) when a port or bus cannot be read or contradicts itself: a
    /// count past what a port holds, a CLAP port with `CLAP_INVALID_ID`. The reason says `ports: ` and which port.
    pub fn ports(&mut self) -> Result<Ports, Error> {
        #[cfg(any(feature = "clap", feature = "vst3"))]
        {
            match self {
                #[cfg(feature = "clap")]
                Plugin::Clap(plugin) => crate::clap::ports(plugin),
                #[cfg(feature = "vst3")]
                Plugin::Vst3(plugin) => crate::vst3::ports(plugin),
            }
        }
        #[cfg(not(any(feature = "clap", feature = "vst3")))]
        match *self {}
    }

    /// The parameters the plugin declares, in the order it lists them.
    ///
    /// A parameter is named by its [`ParamId`](tutti_plugin_types::ParamId), never by its position. One the layer cannot
    /// read is skipped and the rest are kept: a CLAP stepped parameter whose ends are not integers, a range
    /// that is no range, a default outside it, an id an earlier parameter has, a VST 3 parameter with a negative
    /// step count or in a unit that has no path to the root (not listed, or its parents do not lead there). Each skipped parameter is one `tracing` event at `WARN`
    /// with the fields `instance`, `call` (`"params"`), `skipped` (its index in the plugin's list) and `reason`.
    ///
    /// CLAP gives the range and the default in plain values and the module path as the group. VST 3 gives the range as
    /// what the controller answers for the normalized values 0 and 1 (the lesser first), the
    /// default as its plain value at the declared normalized default (the start of the range when none), and the group as
    /// the names of the unit chain from the root's child to the parameter's unit. A stepped range's steps are CLAP's
    /// `max - min` (between integer ends) and VST 3's `stepCount`, never derived from a conversion.
    ///
    /// # Errors
    ///
    /// None in process: a parameter that cannot be read is skipped, and a plugin with no parameters has an empty list. The
    /// call returns a `Result` because the out-of-process twin's call can fail, with the same type.
    pub fn params(&mut self) -> Result<Vec<ParamInfo>, Error> {
        #[cfg(any(feature = "clap", feature = "vst3"))]
        {
            let instance = self.id();
            let listing = match self {
                #[cfg(feature = "clap")]
                Plugin::Clap(plugin) => crate::clap::params(plugin),
                #[cfg(feature = "vst3")]
                Plugin::Vst3(plugin) => crate::vst3::params(plugin),
            };
            Ok(listing.report(instance, "params"))
        }
        #[cfg(not(any(feature = "clap", feature = "vst3")))]
        match *self {}
    }

    /// The format of this plugin.
    #[must_use]
    pub fn format(&self) -> Format {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(_) => Format::Clap,
            #[cfg(feature = "vst3")]
            Plugin::Vst3(_) => Format::Vst3,
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            _ => match *self {},
        }
    }
}
