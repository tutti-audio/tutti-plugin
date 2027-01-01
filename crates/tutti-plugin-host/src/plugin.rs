use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::Report;
use tutti_plugin_types::{
    Closed, Error, Failed, Host, InstanceId, Notify, ParamId, ParamInfo, PluginSource, Ports,
};
use tutti_plugin_types::{EditKind, Notice};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_units::Losses;
use tutti_units::Normalized;

use crate::editor::ResizeAnswer;
use crate::edits::Edits;
use crate::format::{FormatPlugin, Loaded, each_format};
use crate::menu::Menus;
use crate::notices::PendingNotices;
use tutti_plugin_types::Reply;

/// The number of the next instance. Each format's crate counts its own plugins, so their ids can be
/// equal.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// Which plugin an instance is, as its load found it.
pub(crate) struct Identity {
    /// What loads the plugin again: the app's path and the id.
    pub(crate) source: PluginSource,
    pub(crate) plugin_id: PluginId,
    /// The app's function that wakes it.
    pub(crate) notify: Option<Notify>,
}

/// What stays with the plugin from one activation to the next.
#[derive(Default)]
pub(crate) struct Carried {
    /// The notices dropped for want of room since the plugin was loaded, which an activation's
    /// counts go on from.
    pub(crate) notices_lost: Losses,
    /// What an activation gathered for the app and the app has not read.
    pub(crate) queued: VecDeque<Report>,
    /// The values the plugin has not taken, which the next activation gives it: those the last
    /// deactivation left, or those of a state restored since. In id order, each id once.
    pub(crate) pending: Vec<(ParamId, Normalized)>,
    /// What the plugin raised while it restored a state with values to keep, for the next take:
    /// its report that its values changed is of the load, and drops none of them.
    pub(crate) raised: PendingNotices,
}

impl Carried {
    /// Gives up the values left pending for the parameters the plugin's user has edited since:
    /// what the user did is newer.
    pub(crate) fn drop_edited(&mut self, edits: &Edits) {
        if self.pending.is_empty() {
            return;
        }
        let edited: BTreeSet<ParamId> = edits
            .values
            .iter()
            .chain(&edits.taken)
            .map(|&(id, _)| id)
            .chain(edits.notices.iter().filter_map(|notice| match *notice {
                Notice::Edit {
                    id,
                    kind: EditKind::Value(_),
                } => Some(id),
                _ => None,
            }))
            .collect();
        self.pending.retain(|(id, _)| !edited.contains(id));
    }
}

/// A loaded plugin that is not playing yet.
///
/// [Load](Self::load) a plugin, look at its [ports](Self::ports) and [parameters](Self::params),
/// then [activate](Self::activate) it to play audio.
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
/// let mut plugin = Plugin::load("Synth.clap", &host, main_thread).try_wait()?;
///
/// let ports = plugin.ports()?;
/// println!("{} audio outputs", ports.audio_outputs.len());
/// # Ok(())
/// # }
/// ```
pub struct Plugin {
    pub(crate) loaded: Loaded,
    pub(crate) instance: InstanceId,
    /// Which plugin this is, shared with each handle the plugin moves into.
    pub(crate) identity: Rc<Identity>,
    /// What the next activation goes on with. Boxed, as an error may carry the plugin.
    pub(crate) carried: Box<Carried>,
    /// The app's answer to the resizes the plugin's editor asks for, which an
    /// [open](crate::Editor::open_in) sets.
    pub(crate) resize: ResizeAnswer,
    /// The plugin's context menus, which its binding's host hears of.
    pub(crate) menus: Menus,
    /// The edits read and not yet returned. Their values are what an activation gives the
    /// processor: a load that succeeds drops those read before it. Boxed, as an error may carry
    /// the plugin.
    pub(crate) edits: Box<Edits>,
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.loaded.fmt(f)
    }
}

impl Plugin {
    /// Loads a plugin.
    ///
    /// `source` is usually the path of a `.clap` or `.vst3` file. Some files hold several plugins:
    /// use [`PluginSource::with_id`] to say which one you want. A plugin found by a scan can be
    /// passed directly.
    ///
    /// An Audio Unit is loaded by its [id](tutti_plugin_db::PluginId) alone, such
    /// as `au:aufx/dely/appl`: the system knows where it is.
    ///
    /// `host` tells the plugin the name and version of your app.
    ///
    /// The plugin arrives in the [`Reply`]. A CLAP or VST 3 plugin is there when this returns. An
    /// Audio Unit arrives later, and the [`with_notify`](Host::with_notify) function of `host` runs
    /// then.
    ///
    /// # Errors
    ///
    /// The message ends with the file, and the id if `source` has one.
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the file holds several plugins and
    ///   `source` does not say which (the message lists their ids), `source` is an id alone and the
    ///   format needs a file, the file name is not one of a known format, or the host's name or
    ///   version contains a NUL byte.
    /// - [`NotFound`](crate::ErrorKind::NotFound): the file is not a plugin, or has no plugin with
    ///   that id, or the system has no such Audio Unit.
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): this build does not include the plugin's
    ///   format.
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
    /// let plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread).try_wait()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load(
        source: impl Into<PluginSource>,
        host: &Host,
        main: MainThreadMarker,
    ) -> Reply<Plugin> {
        let resize: ResizeAnswer = Rc::new(RefCell::new(crate::editor::no_resize_answer()));
        let menus = Menus::default();
        let source = source.into();
        let notify = host.notify();
        let loaded = Loaded::load(&source, host, Rc::clone(&resize), menus.clone(), main);
        crate::reply::then_on_this_thread(loaded, |loaded| {
            // Every failure of a load passes here, so here the plugin is named.
            let (loaded, id) = loaded.map_err(|error| error.with_plugin(&source))?;
            Ok(Plugin {
                loaded,
                identity: Rc::new(Identity {
                    source: source.with_id(id.clone()),
                    plugin_id: id,
                    notify,
                }),
                instance: InstanceId(NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed)),
                carried: Box::default(),
                resize,
                menus,
                edits: Box::default(),
            })
        })
    }

    /// Runs `load`, which replaces the plugin's values. The edits made before it are read first:
    /// their notices are kept for the next take, and their values are dropped unless the load
    /// fails. What the plugin edits during the load stays with the plugin, and is newer.
    pub(crate) fn replace_values(
        &mut self,
        load: impl FnOnce(&mut Loaded) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.read_edits();
        load(&mut self.loaded)?;
        self.carried.pending.clear();
        self.edits.values.clear();
        self.edits.taken.clear();
        Ok(())
    }

    /// Reads the edits the plugin's user has made, and keeps them for the next take. Raised
    /// flags stay as they are.
    pub(crate) fn read_edits(&mut self) {
        // A take with nothing raised makes no call into the plugin and reads its edits alone.
        let edits = each_format!(&mut self.loaded, Loaded(plugin) => {
            FormatPlugin::finish_take(plugin, &mut PendingNotices::default())
        });
        self.carried.drop_edited(&edits);
        self.edits.append(edits);
    }

    /// Returns the id of this instance.
    ///
    /// Two plugins loaded in this process never have the same id, even if they come from the same
    /// file.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.instance
    }

    /// What the plugin has raised since the last take, with what was kept of a load. A report
    /// that the plugin changed its values itself, since then, drops those left pending.
    pub(crate) fn take_raised_since_load(&mut self) -> PendingNotices {
        let new = self.take_raised();
        if new.values {
            self.carried.pending.clear();
        }
        let mut raised = std::mem::take(&mut self.carried.raised);
        raised.merge(new);
        raised
    }

    /// Closes the plugin and frees its resources.
    ///
    /// The reports you have not read are lost.
    ///
    /// This never waits. Dropping the plugin closes it too, but `close` also returns the last
    /// messages the plugin logged.
    ///
    /// # Errors
    ///
    /// [`Busy`](crate::ErrorKind::Busy) if another thread is using the plugin at this moment. The
    /// error holds the plugin, so you can try again.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// match plugin.close() {
    ///     Ok(closed) => println!("{} log messages", closed.plugin_logs.len()),
    ///     // `failed` still holds the plugin, to close later.
    ///     Err(failed) => println!("{}", failed.error()),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn close(self) -> Result<Closed, Failed<Plugin>> {
        each_format!(self.loaded, Loaded(plugin) => FormatPlugin::close(plugin)).map_err(|failed| {
            failed.map(|loaded| Plugin {
                loaded,
                instance: self.instance,
                identity: self.identity,
                carried: self.carried,
                resize: self.resize,
                menus: self.menus,
                edits: self.edits,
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

    /// Returns the underlying Audio Unit, or `None` if this is not an Audio Unit.
    ///
    /// Use it for features that only Audio Units have.
    #[cfg(all(feature = "au", target_os = "macos"))]
    pub fn as_au_mut(&mut self) -> Option<&mut tutti_au::Plugin<tutti_au::Inactive>> {
        let plugin: Option<&mut crate::au::AuPlugin> = each_format!(&mut self.loaded, Loaded(plugin) => (plugin as &mut dyn Any).downcast_mut());
        plugin.map(|plugin| &mut plugin.unit)
    }

    /// Returns the plugin's audio and event ports.
    ///
    /// Inputs and outputs are separate lists, in the plugin's own order. A port is identified by
    /// its index in its list.
    ///
    /// # Errors
    ///
    /// [`Malformed`](crate::ErrorKind::Malformed) if the plugin describes a port in a way that
    /// makes no sense. The message says which port. The whole call fails, because leaving out one
    /// port would change the index of the ones after it.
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
    /// - CLAP does not say which audio ports are on by default, so all of them are. VST 3 does, and
    ///   its answer is used. Of an Audio Unit's buses the first of each direction is on.
    /// - An Audio Unit has an event input for each of its MIDI cables, and an event output for each
    ///   MIDI output it names.
    /// - A channel arrangement with no variant in [`ChannelMap`](tutti_buffers::ChannelMap) is
    ///   reported as `Discrete` with the number of channels the plugin gave.
    /// - If you set values on the CLAP plugin that must come before anything else
    ///   (`set_bound_value`), do so before this call. [`activate`](Self::activate) reads the ports
    ///   too.
    pub fn ports(&mut self) -> Result<Ports, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::ports(plugin))
    }

    /// Returns the plugin's parameters, in the plugin's own order.
    ///
    /// Always refer to a parameter by its [`ParamId`], not by its position in this
    /// list.
    ///
    /// If one parameter cannot be read, its place in the list holds the error and the others are
    /// still returned.
    ///
    /// # Errors
    ///
    /// The outer error is for a list that could not be read at all. That does not happen with a
    /// plugin in this process; it can with a plugin in a server, and the return type is the same
    /// there.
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
    /// - A parameter is an error if its range is invalid, its default is outside the range, or its
    ///   id was already used. So is a stepped CLAP parameter whose range does not start and end on
    ///   whole numbers, and a VST 3 parameter with a negative step count or in a group that does
    ///   not exist.
    /// - The range of a VST 3 parameter is what the plugin answers for the normalized values 0 and
    ///   1, the smaller first.
    /// - The number of steps is `max - min` for CLAP and `stepCount` for VST 3. An Audio Unit's
    ///   switches and lists have steps.
    /// - The group is the module path for CLAP, the names of the units the parameter is in for VST
    ///   3, and the names of its groups for an Audio Unit.
    /// - An Audio Unit's parameter gets its id from its key path, which Apple has a host keep: its
    ///   address may change in a new version of the unit. Two parameters whose paths give one id
    ///   are an error at the second.
    /// - An Audio Unit declares no default values: the default is the value the parameter had when
    ///   the unit was loaded.
    pub fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        Ok(each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::params(plugin)))
    }

    /// Returns the plugin's value of a parameter, as
    /// [`Controller::value`](crate::Controller::value) does for a plugin that is active.
    ///
    /// A value left pending by the last [deactivation](crate::Controller::deactivate), or by a
    /// state [restored](Self::restore) since, is what this returns: the next activation gives it
    /// to the plugin. Otherwise it is the plugin's own value. A value outside the parameter's
    /// range is moved to the nearest end of it.
    ///
    /// # Errors
    ///
    /// Those of [`Controller::value`](crate::Controller::value), and
    /// [`NotFound`](crate::ErrorKind::NotFound) for a parameter the plugin does not list now.
    ///
    /// See [`Controller::value`](crate::Controller::value) for an example.
    pub fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        self.read_edits();
        if let Ok(at) = self
            .carried
            .pending
            .binary_search_by_key(&id, |&(id, _)| id)
        {
            return Ok(self.carried.pending[at].1);
        }
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::value(plugin, id))
    }

    /// As [`Controller::to_plain`](crate::Controller::to_plain).
    ///
    /// # Errors
    ///
    /// Those of [`value`](Self::value) and [`Controller::to_plain`](crate::Controller::to_plain).
    ///
    /// See [`Controller::value`](crate::Controller::value) for an example.
    pub fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::to_plain(plugin, id, value))
    }

    /// As [`Controller::to_normalized`](crate::Controller::to_normalized).
    ///
    /// # Errors
    ///
    /// Those of [`value`](Self::value) and
    /// [`Controller::to_normalized`](crate::Controller::to_normalized).
    ///
    /// See [`Controller::value`](crate::Controller::value) for an example.
    pub fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::to_normalized(plugin, id, plain))
    }

    /// As [`Controller::value_to_text`](crate::Controller::value_to_text).
    ///
    /// # Errors
    ///
    /// Those of [`value`](Self::value) and
    /// [`Controller::value_to_text`](crate::Controller::value_to_text).
    ///
    /// See [`Controller::value`](crate::Controller::value) for an example.
    pub fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::value_to_text(plugin, id, value))
    }

    /// As [`Controller::text_to_value`](crate::Controller::text_to_value).
    ///
    /// # Errors
    ///
    /// Those of [`value`](Self::value) and
    /// [`Controller::text_to_value`](crate::Controller::text_to_value).
    ///
    /// See [`Controller::value`](crate::Controller::value) for an example.
    pub fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => FormatPlugin::text_to_value(plugin, id, text))
    }

    /// Returns the plugin's format.
    #[must_use]
    pub fn format(&self) -> Format {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::format(plugin))
    }

    /// Returns what loads this plugin again: the path as you gave it to [`load`](Self::load), and
    /// the [id](Self::plugin_id) of the plugin that was loaded, also where you gave a path alone.
    /// An Audio Unit has its id alone.
    ///
    /// A relative path stays relative. An active plugin's
    /// [`Controller::source`](crate::Controller::source) answers the same.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Host, MainThreadMarker, Plugin};
    ///
    /// # fn example(
    /// #     plugin: Plugin,
    /// #     host: &Host,
    /// #     main_thread: MainThreadMarker,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// let source = plugin.source().clone();
    /// plugin.close().map_err(tutti_plugin_host::Error::from)?;
    /// let again = Plugin::load(source, host, main_thread).try_wait()?;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn source(&self) -> &PluginSource {
        &self.identity.source
    }

    /// Returns which plugin this is: the id a scan lists it under and [`PluginSource::with_id`]
    /// loads it by.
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
        self.identity.plugin_id.clone()
    }

    /// Returns the plugin's own name.
    #[must_use]
    pub fn name(&self) -> &str {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::name(plugin))
    }

    /// Returns who made the plugin, as the plugin says it, or `None` if it gives none or a blank
    /// one.
    #[must_use]
    pub fn vendor(&self) -> Option<&str> {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::vendor(plugin))
    }

    /// Returns the plugin's version as text, or `None` if it gives none or a blank one. The form
    /// differs from plugin to plugin.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        each_format!(&self.loaded, Loaded(plugin) => FormatPlugin::version(plugin))
    }
}
