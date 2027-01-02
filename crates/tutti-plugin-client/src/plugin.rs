use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use tutti_buffers::Float;
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{
    Closed, ControlPage, Error, InstanceId, MenuAction, MenuItem, NoteName, ParamId, ParamInfo,
    PluginSource, PortConfig, PortConfigId, Ports, PresetLocation, ProgramList, Setup, State,
    StatePurpose, TrackInfo,
};
use tutti_units::Normalized;

use crate::Editor;
use crate::Reply;
use crate::activation::{self, Activate};
use crate::connection::Connection;
use crate::reply::another;
use tutti_plugin_wire::{Answer, Ask};

/// Which plugin an instance is, as the server said when it loaded it.
pub(crate) struct Identity {
    /// What loads the plugin again: the app's path and the id the server said.
    pub(crate) source: PluginSource,
    pub(crate) plugin_id: PluginId,
    pub(crate) name: String,
    pub(crate) vendor: Option<String>,
    pub(crate) version: Option<String>,
}

/// A loaded plugin in a [`Server`](crate::Server) that is not playing yet.
///
/// It works like the `Plugin` of `tutti-plugin-host`, which runs in your own process. The
/// difference is that the answers come from another process, so most methods return a [`Reply`] to
/// wait for. The errors have the same kinds, plus
/// [`ErrorKind::Gone`](tutti_plugin_types::ErrorKind::Gone) when the server has ended.
///
/// Dropping the plugin closes it, without waiting.
///
/// # Examples
///
/// Show a parameter the way the plugin words it, and set up the value your user typed:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::Plugin;
///
/// fn show_first(plugin: &mut Plugin) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     let params = plugin.params().wait_timeout(timeout)?;
///     let Some(Ok(param)) = params.first() else {
///         return Ok(());
///     };
///
///     // A normalized value runs from 0 to 1. A plain one is in the plugin's own unit.
///     let value = plugin.value(param.id()).wait_timeout(timeout)?;
///     let text = plugin.value_to_text(param.id(), value).wait_timeout(timeout)?;
///     let plain = plugin.to_plain(param.id(), value).wait_timeout(timeout)?;
///     println!("{}: {text} ({plain})", param.name());
///
///     // And back again.
///     let typed = plugin.text_to_value(param.id(), &text).wait_timeout(timeout)?;
///     let normalized = plugin.to_normalized(param.id(), plain).wait_timeout(timeout)?;
///     println!("{typed:?} {normalized:?}");
///     Ok(())
/// }
/// ```
///
/// Save the plugin's state, give it back and close the plugin:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::{Plugin, StatePurpose};
///
/// fn save_and_close(mut plugin: Plugin) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     let state = plugin.save(StatePurpose::Project).wait_timeout(timeout)?;
///     plugin.restore(&state, StatePurpose::Project).wait_timeout(timeout)?;
///     plugin.close().wait_timeout(timeout)?;
///     Ok(())
/// }
/// ```
///
/// Get it ready to play:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::tutti_buffers::MaxBlock;
/// use tutti_plugin_client::tutti_units::{SampleRate, Samples};
/// use tutti_plugin_client::{Layout, Plugin, Setup};
///
/// fn play(mut plugin: Plugin) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     let layout = Layout::default_for(&plugin.ports().wait_timeout(timeout)?);
///     let block = MaxBlock::new(Samples::new(512)).unwrap();
///     let setup = Setup::new(SampleRate::HZ_48000, block, layout);
///     let (controller, processor) = plugin.activate::<f32>(setup).wait_timeout(timeout)?;
///     // `processor` goes to the audio thread. Once it is back:
///     controller.close(processor).wait_timeout(timeout)?;
///     Ok(())
/// }
/// ```
pub struct Plugin {
    connection: Arc<Connection>,
    id: InstanceId,
    identity: Arc<Identity>,
    /// Whether the plugin has an editor, as the server said.
    editor: bool,
    /// Whether the server still has to be told to close it.
    open: bool,
    /// Whether the instance has gone on to another handle, which the drop then leaves alone.
    moved: bool,
}

impl Plugin {
    pub(crate) fn new(
        connection: Arc<Connection>,
        id: InstanceId,
        identity: Arc<Identity>,
        editor: bool,
    ) -> Plugin {
        Plugin {
            connection,
            id,
            identity,
            editor,
            open: true,
            moved: false,
        }
    }

    /// Returns the id of this instance.
    ///
    /// Two plugins your app loads never have the same id, even if they are in different servers.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.id
    }

    #[cfg(feature = "ara")]
    pub(crate) fn connection(&self) -> &Arc<Connection> {
        &self.connection
    }

    /// Returns the plugin's format.
    #[must_use]
    pub fn format(&self) -> Format {
        self.identity.plugin_id.format()
    }

    /// Returns what loads this plugin again: the path as you gave it to
    /// [`Server::load`](crate::Server::load), and the [id](Self::plugin_id) of the plugin that was
    /// loaded, also where you gave a path alone. An Audio Unit has its id alone.
    ///
    /// A relative path stays relative: a server takes it from the folder your app was in when it
    /// started that server. The answer waits for no server, and is still there after the server
    /// has ended. An active plugin's [`Controller::source`](crate::Controller::source) answers the
    /// same.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(
    /// #     plugin: tutti_plugin_client::Plugin,
    /// #     server: &tutti_plugin_client::Server,
    /// #     host: &tutti_plugin_client::Host,
    /// # ) {
    /// let source = plugin.source().clone();
    /// drop(plugin);
    /// let again = server.load(source, host);
    /// # }
    /// ```
    #[must_use]
    pub fn source(&self) -> &PluginSource {
        &self.identity.source
    }

    /// Returns which plugin this is: the id a scan lists it under and
    /// [`PluginSource::with_id`] loads it by.
    ///
    /// [`id`](Self::id) is the id of this instance, which two instances of one plugin do not share.
    #[must_use]
    pub fn plugin_id(&self) -> PluginId {
        self.identity.plugin_id.clone()
    }

    /// Returns the plugin's own name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.identity.name
    }

    /// Returns who made the plugin, as the plugin says it, or `None` if it gives none or a blank
    /// one.
    #[must_use]
    pub fn vendor(&self) -> Option<&str> {
        self.identity.vendor.as_deref()
    }

    /// Returns the plugin's version as text, or `None` if it gives none or a blank one. The form
    /// differs from plugin to plugin.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.identity.version.as_deref()
    }

    /// Asks for the plugin's audio and event ports.
    ///
    /// Inputs and outputs are separate lists, in the plugin's own order. A port is identified by
    /// its index in its list.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn ports(&mut self) -> Reply<Ports> {
        self.connection.ask_for(self.id, Ask::Ports)
    }

    /// Asks for the port configurations the plugin offers, in the plugin's own order. A
    /// configuration can change how many audio ports the plugin has, which a
    /// [`Layout`](crate::Layout) cannot.
    ///
    /// The list is empty for a plugin that offers none.
    ///
    /// # Errors
    ///
    /// [`Malformed`](tutti_plugin_types::ErrorKind::Malformed) if the plugin describes a
    /// configuration in a way that makes no sense. A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_plugin_client::Layout;
    ///
    /// # fn example(plugin: &mut tutti_plugin_client::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// let timeout = Duration::from_secs(10);
    /// let configs = plugin.port_configs().wait_timeout(timeout)?;
    /// if let Some(most) = configs.iter().max_by_key(|config| config.audio_outputs) {
    ///     plugin.select_port_config(most.id).wait_timeout(timeout)?;
    /// }
    /// // Read the ports after selecting, and activate with a layout made from them.
    /// let layout = Layout::default_for(&plugin.ports().wait_timeout(timeout)?);
    /// # let _ = layout;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP: the plugin's `audio-ports-config` list.
    /// - VST 3 has no such list, so it is always empty, as for an [Audio Unit](crate::limits).
    pub fn port_configs(&mut self) -> Reply<Vec<PortConfig>> {
        self.connection.ask_for(self.id, Ask::PortConfigs)
    }

    /// Asks which configuration the plugin's ports are in.
    ///
    /// It is `None` when the plugin does not say, or when its ports are as none of its
    /// configurations.
    ///
    /// # Errors
    ///
    /// A plugin can fail with any kind.
    ///
    /// # Format details
    ///
    /// - CLAP: what `audio-ports-config-info` says. A plugin without that optional extension does
    ///   not say.
    /// - VST 3 has no configurations, so it is always `None`, as for an Audio Unit.
    pub fn current_port_config(&mut self) -> Reply<Option<PortConfigId>> {
        self.connection.ask_for(self.id, Ask::CurrentPortConfig)
    }

    /// Changes the plugin's audio ports to those of one of its
    /// [configurations](Self::port_configs).
    ///
    /// Read [`ports`](Self::ports) again afterwards, and make the [`Layout`](crate::Layout) you
    /// activate with from those. An activation with such a layout keeps the configuration.
    ///
    /// # Errors
    ///
    /// - [`Refused`](tutti_plugin_types::ErrorKind::Refused): the plugin does not select it, as for
    ///   an id it does not have.
    /// - [`Unsupported`](tutti_plugin_types::ErrorKind::Unsupported): the plugin has no port
    ///   configurations, as no VST 3 plugin or Audio Unit has.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn select_port_config(&mut self, id: PortConfigId) -> Reply<()> {
        self.connection.ask_for(self.id, Ask::SelectPortConfig(id))
    }

    /// Asks for the plugin's parameters, in the plugin's own order.
    ///
    /// Always refer to a parameter by its [`ParamId`], not by its position in this
    /// list. If one parameter cannot be read, its place in the list holds the error.
    pub fn params(&mut self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.connection.ask_for(self.id, Ask::Params)
    }

    /// Asks for the plugin's value of a parameter, as
    /// [`Controller::value`](crate::Controller::value) does for a plugin that is active.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn value(&mut self, id: ParamId) -> Reply<Normalized> {
        self.connection.ask_for(self.id, Ask::Value { id })
    }

    /// Asks for the text the plugin shows for a value, such as `-6.0 dB`.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Reply<String> {
        let ask = Ask::ValueToText { id, value };
        self.connection.ask_for(self.id, ask)
    }

    /// Asks the plugin what value a text such as `-6.0 dB` stands for.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn text_to_value(&mut self, id: ParamId, text: &str) -> Reply<Normalized> {
        let text = Cow::Borrowed(text);
        let ask = Ask::TextToValue { id, text };
        self.connection.ask_for(self.id, ask)
    }

    /// Converts a normalized value to the plugin's own scale, such as decibels or hertz.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn to_plain(&mut self, id: ParamId, value: Normalized) -> Reply<f64> {
        let ask = Ask::ToPlain { id, value };
        self.connection.ask_for(self.id, ask)
    }

    /// Converts a value on the plugin's own scale to a normalized one, between 0 and 1.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn to_normalized(&mut self, id: ParamId, plain: f64) -> Reply<Normalized> {
        let ask = Ask::ToNormalized { id, plain };
        self.connection.ask_for(self.id, ask)
    }

    /// Asks for the names the plugin gives to notes, such as the drums of a drum machine.
    ///
    /// The list is empty for a plugin that names none, and
    /// [always for an Audio Unit](crate::limits). Ask again after
    /// [`Notice::NoteNamesChanged`](crate::Notice::NoteNamesChanged). What the formats
    /// name is as for `note_names` of a plugin in your own process. For VST 3, choosing another
    /// program raises no notice: ask again after you do.
    pub fn note_names(&mut self) -> Reply<Vec<NoteName>> {
        self.connection.ask_for(self.id, Ask::NoteNames)
    }

    /// Asks for the pages of parameters the plugin puts on the eight knobs of a hardware
    /// controller.
    ///
    /// The list is empty for a plugin that has none. A CLAP plugin says that they changed with
    /// [`Notice::ControlPagesChanged`](crate::Notice::ControlPagesChanged), and which
    /// one to show with
    /// [`Notice::ControlPageSuggested`](crate::Notice::ControlPageSuggested). What the
    /// formats list is as for `control_pages` of a plugin in your own process.
    ///
    /// The reply fails with [`ErrorKind::Malformed`](tutti_plugin_types::ErrorKind::Malformed) if
    /// the plugin describes a page in a way that makes no sense, and with
    /// [`ErrorKind::Unsupported`](tutti_plugin_types::ErrorKind::Unsupported) if a VST 3 plugin
    /// makes its pages from templates.
    pub fn control_pages(&mut self) -> Reply<Vec<ControlPage>> {
        self.connection.ask_for(self.id, Ask::ControlPages)
    }

    /// Asks for the parameter of this plugin that does what `param` did in the plugin `replaced`.
    /// It is `None` if the plugin has no such parameter.
    ///
    /// Use it when a project's plugin is not installed and your user opens the project with one
    /// that replaces it, which `Database::replacements` of `tutti-plugin-db` finds.
    /// [Restore](Self::restore) the old plugin's state in the new one unchanged, and ask this for
    /// each parameter your project automates.
    ///
    /// The reply fails with [`ErrorKind::Unsupported`](tutti_plugin_types::ErrorKind::Unsupported)
    /// if the plugin does not say, as many VST 3 plugins do not, and no CLAP plugin or Audio Unit
    /// does; and with [`ErrorKind::InvalidInput`](tutti_plugin_types::ErrorKind::InvalidInput) if
    /// `replaced` is no VST 3 plugin.
    pub fn compatible_param(
        &mut self,
        replaced: &PluginId,
        param: ParamId,
    ) -> Reply<Option<ParamId>> {
        let ask = Ask::CompatibleParam {
            replaced: Cow::Borrowed(replaced),
            param,
        };
        self.connection.ask_for(self.id, ask)
    }

    /// Asks for the programs you can choose among, one list for each parameter that chooses one.
    ///
    /// The list is empty for a plugin with none, and always for a CLAP plugin or an
    /// [Audio Unit](crate::limits). Ask again after
    /// [`Notice::ProgramsChanged`](crate::Notice::ProgramsChanged). To choose a
    /// program, activate the plugin and [set](crate::Controller::set) the list's parameter to the
    /// program's value. What is listed is as for `programs` of a plugin in your own process.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # fn example(plugin: &mut tutti_plugin_client::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// for list in plugin.programs().wait_timeout(Duration::from_secs(10))? {
    ///     println!("{}: {} programs", list.name, list.programs.len());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn programs(&mut self) -> Reply<Vec<ProgramList>> {
        self.connection.ask_for(self.id, Ask::Programs)
    }

    /// Has a CLAP plugin or an Audio Unit load a preset from its own files, or one built into it,
    /// like `load_preset` of a plugin in your own process.
    ///
    /// A CLAP plugin also reports how it went, in
    /// [`Notice::PresetLoaded`](crate::Notice::PresetLoaded) or
    /// [`Notice::PresetFailed`](crate::Notice::PresetFailed). Read every value you show again after
    /// the reply.
    ///
    /// Fails with [`ErrorKind::Unsupported`](tutti_plugin_types::ErrorKind::Unsupported) for a VST
    /// 3 plugin, and a CLAP plugin that loads no preset itself. The other errors are those of a
    /// plugin in your own process.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # fn example(plugin: &mut tutti_plugin_client::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// plugin.load_preset("/presets/pad.fxp", None).wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load_preset(
        &mut self,
        location: impl Into<PresetLocation>,
        key: Option<&str>,
    ) -> Reply<()> {
        let ask = Ask::LoadPreset {
            location: Cow::Owned(location.into()),
            key: key.map(Cow::Borrowed),
            turn: 0,
        };
        self.connection.ask_for(self.id, ask)
    }

    /// Asks for the plugin's own entries for a menu your app opens on one of its parameters, or,
    /// with `None`, on the plugin as a whole, like `menu_items` of a plugin in your own process.
    ///
    /// The list is empty for a plugin that has none, and always for a VST 3 plugin or an
    /// [Audio Unit](crate::limits). Give the action of the entry your user picks to
    /// [`run_menu_item`](Self::run_menu_item). A menu the plugin asks for comes in
    /// [`Notice::MenuRequested`](crate::Notice::MenuRequested).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # fn example(plugin: &mut tutti_plugin_client::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// let entries = plugin.menu_items(None).wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn menu_items(&mut self, param: Option<ParamId>) -> Reply<Vec<MenuItem>> {
        self.connection.ask_for(self.id, Ask::MenuItems { param })
    }

    /// Does what an entry of one of the plugin's menus says, like `run_menu_item` of a plugin in
    /// your own process: a menu it asked for
    /// ([`Notice::MenuRequested`](crate::Notice::MenuRequested)), or the entries of
    /// [`menu_items`](Self::menu_items).
    ///
    /// The errors are those of a plugin in your own process. Nothing waits in the server while you
    /// show a menu, so you can make other calls, close the editor or the plugin, or drop the server
    /// with it open.
    ///
    /// The reply arrives when the plugin is done with the item. One that opens a dialog may not be
    /// done until your user closes it, and the other calls to the server then wait with it.
    ///
    /// It has [no time limit](crate::Timeouts#a-plugins-menu-items), so a menu item that hangs is
    /// found by none: [`Server::kill`](crate::Server::kill) ends it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::{MenuItem, Notice, Report};
    ///
    /// # fn example(
    /// #     plugin: &mut tutti_plugin_client::Plugin,
    /// #     reports: &mut tutti_plugin_client::Reports,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// while let Some(report) = reports.try_next() {
    ///     if let Report::Notice(Notice::MenuRequested(menu)) = report {
    ///         // Show the menu. Here the first entry is picked.
    ///         if let Some(MenuItem::Entry { action, .. }) = menu.items.first() {
    ///             plugin.run_menu_item(*action).wait_timeout(Duration::from_secs(10))?;
    ///         }
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn run_menu_item(&mut self, action: MenuAction) -> Reply<()> {
        self.connection.ask_for(self.id, Ask::RunMenuItem(action))
    }

    /// Tells the plugin the name and colour of the track it is on.
    ///
    /// The plugin keeps what you set when you activate and deactivate it. A plugin that has no use
    /// for a track ignores this, and that is not an error.
    ///
    /// Fails with [`ErrorKind::InvalidInput`](tutti_plugin_types::ErrorKind::InvalidInput) if the
    /// name holds a NUL byte, or, for a CLAP plugin, is 256 bytes or more. What differs between the
    /// formats is as for `set_track` of a plugin in your own process.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::TrackInfo;
    ///
    /// # fn example(plugin: &mut tutti_plugin_client::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// let track = TrackInfo {
    ///     name: Some("Drums".into()),
    ///     color: None,
    /// };
    /// plugin.set_track(&track).wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_track(&mut self, track: &TrackInfo) -> Reply<()> {
        self.connection
            .ask_for(self.id, Ask::SetTrack(Cow::Borrowed(track)))
    }

    /// Asks for the plugin's state, so that you can store it in a project or a preset. Say which of
    /// the two it is for: the plugin is told, as by `save` of a plugin in your own process.
    ///
    /// Fails with [`ErrorKind::InvalidInput`](tutti_plugin_types::ErrorKind::InvalidInput) if the
    /// state is too large to send between the processes.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn save(&mut self, purpose: StatePurpose) -> Reply<State> {
        self.connection.ask_for(self.id, Ask::Save(purpose))
    }

    /// Restores a state that was saved earlier. Say what the state is for, as for
    /// [`save`](Self::save).
    ///
    /// Use it only with a state of the same plugin.
    ///
    /// The plugin keeps the values of [`State::pending`], and its next activation gives them to
    /// it, as in your own process. The reply holds those it did not keep, for a parameter it does
    /// not have or one that only reads, each with why.
    ///
    /// Fails with [`ErrorKind::InvalidInput`](tutti_plugin_types::ErrorKind::InvalidInput) if the
    /// state is too large to send between the processes. Nothing is restored then.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn restore(
        &mut self,
        state: &State,
        purpose: StatePurpose,
    ) -> Reply<Vec<(ParamId, Error)>> {
        let ask = Ask::Restore(Cow::Borrowed(state), purpose, 0);
        let name = ask.name();
        self.connection
            .ask(self.id, ask, move |answer| match answer? {
                Answer::Replaced { refused } => Ok(refused),
                _ => Err(another(name)),
            })
    }

    /// Returns the plugin's editor, or `None` for a CLAP plugin that has no window for this
    /// platform and for an Audio Unit that has no view.
    ///
    /// For a VST 3 plugin this is always `Some`, and opening the editor of one that has none fails
    /// with [`ErrorKind::Unsupported`](tutti_plugin_types::ErrorKind::Unsupported), because asking
    /// would build its window.
    ///
    /// The editor is not open yet: call [`Editor::open_window`] or [`Editor::open_in`].
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        self.editor.then(|| Editor::new(&self.connection, self.id))
    }

    /// Closes the plugin and frees its resources.
    ///
    /// You do not have to wait for the reply: the plugin is closed anyway.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn close(mut self) -> Reply<Closed> {
        self.open = false;
        self.connection.ask_for(self.id, Ask::Close)
    }

    /// Gets the plugin ready to play, and splits it into two halves.
    ///
    /// The [`Controller`](crate::Controller) stays on your main thread, and the
    /// [`Processor`](crate::Processor) goes to your audio thread. The plugin itself plays on a
    /// thread in the server.
    ///
    /// `setup` holds the sample rate, the largest block size, and which audio ports to use. `F` is
    /// the sample type, `f32` or `f64`.
    ///
    /// # Errors
    ///
    /// The error holds the plugin, still inactive, so you can try another setup. The kinds are
    /// those of a plugin in your own process, and:
    ///
    /// - [`ErrorKind::Unsupported`](tutti_plugin_types::ErrorKind::Unsupported): also if the blocks
    ///   would be too large to send between the processes. A slot of `tutti-plugin-slot` plays a
    ///   plugin that does not take `F`, by converting.
    /// - [`ErrorKind::Gone`](tutti_plugin_types::ErrorKind::Gone): the server has ended. There is
    ///   no plugin to give back then.
    ///
    /// See [`Plugin`]'s [examples](Plugin#examples).
    pub fn activate<F: Float>(self, setup: Setup) -> Activate<F> {
        activation::activate(self, setup)
    }

    /// [`activate`](Self::activate) with a first table of parameters for `room` of them, for a
    /// test of the second ask.
    #[doc(hidden)]
    pub fn activate_with_table_room<F: Float>(self, setup: Setup, room: usize) -> Activate<F> {
        activation::activate_with_room(self, setup, room)
    }

    /// Gives up this handle for another of the same instance.
    pub(crate) fn into_parts(mut self) -> (Arc<Connection>, InstanceId, Arc<Identity>, bool) {
        self.moved = true;
        (
            Arc::clone(&self.connection),
            self.id,
            Arc::clone(&self.identity),
            self.editor,
        )
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        if self.moved {
            return;
        }
        if self.open {
            // The reply is dropped at once: nothing waits for the answer.
            drop(
                self.connection
                    .ask(self.id, Ask::Close, |answer| answer.map(drop)),
            );
        }
        self.connection.remove(self.id);
    }
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plugin")
            .field("id", &self.id)
            .field("format", &self.format())
            .finish_non_exhaustive()
    }
}
