//! An activation's two ends on the app's side: how [`Plugin::activate`](crate::Plugin::activate)
//! makes them, and the main thread's [`Controller`].

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use tutti_plugin_types::rgb::RGBA8;

use tutti_buffers::Float;
use tutti_ipc_exchange::{Layout as Slots, Requester};
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{
    Activation, AutomationState, Closed, ControlMapping, ControlPage, ControllerCounts,
    Deactivated, EditKind, Error, ErrorKind, Exit, Failed, InstanceId, MenuAction, MenuItem,
    NoteName, Notice, ParamId, ParamInfo, PluginSource, PresetLocation, ProgramList, Setup, State,
    StatePurpose, TrackInfo,
};
use tutti_units::{Normalized, Tail};

use crate::connection::Connection;
use crate::gestures::Gestures;
use crate::notice_tracker::NoticeTracker;
use crate::plugin::Identity;
use crate::reply::{another, lost, ready};
use tutti_plugin_types::{Report, ValueMark};

use crate::reports::{ReportQueue, next_mark};
use crate::values::{self, SharedValues, merge_values};
use crate::{Editor, Plugin, Processor, Reply};
use tutti_plugin_types::hosting::{self, ReplySender};
use tutti_plugin_wire::block::Shape;
use tutti_plugin_wire::{Answer, Ask, table};

/// The reply to [`Plugin::activate`](crate::Plugin::activate).
///
/// If it fails, the error holds the plugin, or `None` if the server has ended.
pub type Activate<F> = Reply<(Controller, Processor<F>), Failed<Option<Plugin>>>;

/// The reply to [`Controller::deactivate`].
///
/// If it fails, the error holds the controller and the processor, or `None` if the plugin is gone.
pub type Deactivate<F> = Reply<Deactivated<Plugin>, Failed<Option<(Controller, Processor<F>)>>>;

/// The reply to [`Controller::close`].
///
/// If it fails, the error holds the controller and the processor, or `None` if the plugin is gone.
pub type Close<F> = Reply<Closed, Failed<Option<(Controller, Processor<F>)>>>;

/// The slots of an activation's exchange. Two: the request that is out and the one after a miss.
const EXCHANGE_DEPTH: usize = 2;

/// The parameters a table is first made for.
const FIRST_ROOM: usize = 1024;

pub(crate) fn activate<F: Float>(plugin: Plugin, setup: Setup) -> Activate<F> {
    activate_with_room(plugin, setup, FIRST_ROOM)
}

pub(crate) fn activate_with_room<F: Float>(
    plugin: Plugin,
    setup: Setup,
    room: usize,
) -> Activate<F> {
    let (connection, instance, identity, has_editor) = plugin.into_parts();
    let (sender, reply) = hosting::channel::<_, Failed<Option<Plugin>>>();
    let activation = PendingActivation::<F> {
        connection: Arc::clone(&connection),
        instance,
        identity,
        has_editor,
        setup,
        sender,
    };
    activation.ask(room);
    hosting::with_owner(reply, connection as _)
}
/// An activation that is asked for.
struct PendingActivation<F: Float> {
    connection: Arc<Connection>,
    instance: InstanceId,
    identity: Arc<Identity>,
    has_editor: bool,
    setup: Setup,
    sender: ReplySender<(Controller, Processor<F>), Failed<Option<Plugin>>>,
}

impl<F: Float> PendingActivation<F> {
    /// Fails, the plugin given back.
    fn give_back(self, error: Error) {
        let plugin = Plugin::new(
            self.connection,
            self.instance,
            self.identity,
            self.has_editor,
        );
        self.sender.send(Err(Failed::new(Some(plugin), error)));
    }

    /// Asks the server, with a table of `room` parameters.
    fn ask(self, room: usize) {
        let shape = Shape::new::<F>(&self.setup);
        let made = exchange(&shape).and_then(|(exchange, mut handles)| {
            let (turn_table, handle) = table::create(room)?;
            handles.push(handle);
            Ok((exchange, handles, turn_table))
        });
        let (exchange, handles, turn_table) = match made {
            Ok(made) => made,
            Err(error) => return self.give_back(error),
        };
        let connection = Arc::clone(&self.connection);
        let instance = self.instance;
        let alive = Arc::new(());
        connection.disconnect_at_exit(exchange.disconnect_handle(), Arc::downgrade(&alive));
        let Some(reports) = connection.reports(instance) else {
            return self.give_back(Error::new(
                ErrorKind::Gone,
                "activate: the plugin was closed",
            ));
        };
        // What the app has not taken: the activation satisfies some of it, and its processor is
        // to be given the edits, unless it is an Audio Unit's, which has them.
        let report_position = reports.last_report_number();
        let edits = match self.identity.plugin_id.format() {
            Format::Au => Vec::new(),
            _ => edited_params(&reports.queued_edits()),
        };
        let ask = Ask::Activate {
            setup: self.setup.clone(),
            wide: F::WIDTH == <f64 as Float>::WIDTH,
            edits,
            room: u32::try_from(room).unwrap_or(u32::MAX),
        };
        // The reader keeps no connection alive.
        let weak_connection = Arc::downgrade(&connection);
        let PendingActivation {
            connection: _,
            instance,
            identity,
            has_editor,
            setup,
            sender,
        } = self;
        let answered = move |answer: Result<Answer, Error>| {
            let Some(connection) = weak_connection.upgrade() else {
                return sender.send(Err(lost(Error::new(
                    ErrorKind::Gone,
                    "activate: the server was dropped",
                ))));
            };
            let pending = PendingActivation {
                connection: Arc::clone(&connection),
                instance,
                identity: Arc::clone(&identity),
                has_editor,
                setup,
                sender,
            };
            match answer {
                Ok(Answer::Activated {
                    activation,
                    params,
                    bypass_param,
                    realtime,
                    accepts,
                    edits,
                }) => {
                    // The activation read the ports, parameters, latency and tail again.
                    reports.rewrite_notices_until(report_position, Notice::before_activation);
                    reports.set_tail(activation.tail());
                    let (values, mut waiting) = values::channel(params, turn_table);
                    if identity.plugin_id.format() == Format::Vst3 {
                        waiting.ask_controller_first();
                        connection.set_values_table(instance, Arc::clone(&values));
                    }
                    let gestures = Arc::new(Gestures::new(waiting.ids()));
                    let tracker = NoticeTracker {
                        format: identity.plugin_id.format(),
                        gestures: Arc::clone(&gestures),
                        values: Arc::clone(&values),
                    };
                    connection.set_tracker(instance, tracker, &edits);
                    let has_ended = Arc::new(AtomicBool::new(false));
                    connection.flag_at_exit(Arc::downgrade(&has_ended));
                    let processor = Processor::new(
                        instance,
                        exchange,
                        shape,
                        waiting,
                        *accepts,
                        gestures,
                        Arc::clone(&has_ended),
                        alive,
                        Arc::clone(&reports),
                    );
                    let controller = Controller {
                        connection,
                        id: instance,
                        identity,
                        activation: *activation,
                        bypass_param,
                        values,
                        has_ended,
                        realtime,
                        has_editor,
                        open: true,
                        reports,
                    };
                    pending.sender.send(Ok((controller, processor)));
                }
                // More parameters than the table had room for: asked again with room for them.
                Ok(Answer::NeedsRoom(needed))
                    if usize::try_from(needed)
                        .is_ok_and(|needed| needed > room && needed <= table::MOST_PARAMETERS) =>
                {
                    pending.ask(needed as usize);
                }
                Ok(_) => pending.give_back(another("activate")),
                Err(error) if error.kind() == ErrorKind::Gone => {
                    connection.remove(instance);
                    pending.sender.send(Err(lost(error)));
                }
                Err(error) => pending.give_back(error),
            }
        };
        connection.ask_then(instance, ask, handles, Box::new(answered));
    }
}

/// An exchange of `shape`'s slots, and the handles of the server's end.
fn exchange(shape: &Shape) -> Result<(Requester, Vec<tutti_ipc_channel::OwnedHandle>), Error> {
    let slots =
        Slots::new(shape.request_len(), shape.reply_len(), EXCHANGE_DEPTH).map_err(|e| {
            Error::new(
                ErrorKind::Unsupported,
                "activate: the blocks of this setup are too large to carry to the server",
            )
            .with_source(e)
        })?;
    let failed = || {
        Error::new(
            ErrorKind::Io,
            "activate: no shared memory for the plugin's blocks",
        )
    };
    let (exchange, peer_handles) = Requester::create(slots).map_err(|e| failed().with_source(e))?;
    Ok((exchange, peer_handles.into()))
}

/// The parameters that `notices`, which are edits, give a value.
fn edited_params(notices: &[(u64, Notice)]) -> Vec<ParamId> {
    let mut ids: Vec<ParamId> = notices
        .iter()
        .filter_map(|(_, notice)| match notice {
            Notice::Edit {
                id,
                kind: EditKind::Value(_),
            } => Some(*id),
            _ => None,
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The main-thread half of an active plugin in a [`Server`](crate::Server).
///
/// It works like the `Controller` of `tutti-plugin-host`, which runs in your own process, except
/// that calls that need an answer from the plugin return a [`Reply`].
///
/// When you are done, stop your audio callback and call [`close`](Self::close) with the processor.
/// Dropping the controller also ends the plugin, without waiting.
///
/// # Examples
///
/// Turn the first parameter to the middle of its range, and read back what the plugin shows:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::tutti_units::Normalized;
/// use tutti_plugin_client::{Controller, StatePurpose};
///
/// fn turn_first(controller: &mut Controller) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     let params = controller.params().wait_timeout(timeout)?;
///     let Some(Ok(param)) = params.first() else {
///         return Ok(());
///     };
///     let middle = Normalized::new(0.5).ok_or("not between 0 and 1")?;
///
///     // `set` does not wait. The plugin gets the value with a block you send.
///     controller.set(param.id(), middle)?;
///     let value = controller.value(param.id()).wait_timeout(timeout)?;
///     let text = controller.value_to_text(param.id(), value).wait_timeout(timeout)?;
///     println!("{} is now {text}", param.name());
///
///     // The same in the plugin's own unit, and from text.
///     let plain = controller.to_plain(param.id(), value).wait_timeout(timeout)?;
///     let again = controller.to_normalized(param.id(), plain).wait_timeout(timeout)?;
///     let typed = controller.text_to_value(param.id(), &text).wait_timeout(timeout)?;
///     println!("{again:?} {typed:?}");
///
///     // The state holds the value too.
///     let state = controller.save(StatePurpose::Project).wait_timeout(timeout)?;
///     controller.restore(&state, StatePurpose::Project).wait_timeout(timeout)?;
///     Ok(())
/// }
/// ```
///
/// Stop playing. Both halves go in, so take the processor back from your audio thread first:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::{Controller, Processor};
///
/// fn stop(
///     controller: Controller,
///     processor: Processor<f32>,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     let deactivated = controller.deactivate(processor).wait_timeout(Duration::from_secs(10))?;
///     // The plugin is loaded still, and can be activated again.
///     let plugin = deactivated.plugin;
///     # let _ = plugin;
///     Ok(())
/// }
/// ```
pub struct Controller {
    connection: Arc<Connection>,
    id: InstanceId,
    identity: Arc<Identity>,
    activation: Activation,
    bypass_param: Option<ParamId>,
    values: Arc<SharedValues>,
    /// Tells the processor that the activation or the server has ended.
    has_ended: Arc<AtomicBool>,
    realtime: Option<Error>,
    /// Whether the plugin has an editor, as the server said.
    has_editor: bool,
    open: bool,
    reports: Arc<ReportQueue>,
}

/// Whether the plugin's main side is told of a value as soon as it is set: a VST 3 edit controller
/// has values of its own, and an Audio Unit tells its window nothing of a value that comes with a
/// block.
fn takes_values_at_once(format: Format) -> bool {
    matches!(format, Format::Vst3 | Format::Au)
}

impl Controller {
    fn format(&self) -> Format {
        self.identity.plugin_id.format()
    }

    /// Returns what loads this plugin again, the same as [`Plugin::source`](crate::Plugin::source).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &tutti_plugin_client::Controller) {
    /// println!("load it again with {:?}", controller.source());
    /// # }
    /// ```
    #[must_use]
    pub fn source(&self) -> &PluginSource {
        &self.identity.source
    }

    /// Returns which plugin this is, the same as [`Plugin::plugin_id`](crate::Plugin::plugin_id).
    #[must_use]
    pub fn plugin_id(&self) -> PluginId {
        self.identity.plugin_id.clone()
    }

    /// Returns the plugin's name, the same as [`Plugin::name`](crate::Plugin::name).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.identity.name
    }

    /// Returns how the server ended, once it has. It never waits.
    ///
    /// It is there from the moment a block fails because the server ended, which can be before
    /// [`Report::Ended`](crate::Report::Ended) comes.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &tutti_plugin_client::Controller) {
    /// if let Some(exit) = controller.server_exit() {
    ///     println!("the server ended: {:?}", exit.cause());
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn server_exit(&self) -> Option<Exit> {
        self.connection.server_exit()
    }

    /// Returns who made the plugin, the same as [`Plugin::vendor`](crate::Plugin::vendor).
    #[must_use]
    pub fn vendor(&self) -> Option<&str> {
        self.identity.vendor.as_deref()
    }

    /// Returns the plugin's version, the same as [`Plugin::version`](crate::Plugin::version).
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.identity.version.as_deref()
    }

    /// Returns what the plugin reported when it was activated, such as its latency.
    ///
    /// This does not change while the plugin is active. If the plugin wants to change one of these
    /// values, its [`Reports`](crate::Reports) say [`Notice::Restart`], and you get the new value
    /// from the next activation. Its tail alone can change meanwhile: see [`tail`](Self::tail).
    #[must_use]
    pub fn activation(&self) -> &Activation {
        &self.activation
    }

    /// Returns the id of this instance, the same as before it was activated.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.id
    }

    /// Returns why the server's audio thread could not get real-time priority, or `None` if it has
    /// it.
    ///
    /// Without real-time priority the audio is more likely to drop out when the computer is busy.
    /// This is also `None` for a plugin that renders [offline](crate::ProcessMode::Offline), which
    /// does not need it.
    ///
    /// # Details
    ///
    /// On Linux, a server that the system refuses asks the RealtimeKit system service, unless it
    /// was built without that. If neither gives the priority, the cause of this error says what
    /// each answered.
    ///
    /// RealtimeKit gives priority on its own terms:
    ///
    /// - A real-time thread of the server may not run for longer than 0.2 s (its default) without
    ///   pausing. If a plugin does, the system ends the server, and every plugin in that server
    ///   ends with it, as if the server had crashed.
    /// - By default one user has at most 25 real-time threads from it, in 15 processes, and 25
    ///   requests in 20 seconds, shared with other programs such as the sound server. Each active
    ///   plugin takes one thread and one request, so in a large project some plugins can be
    ///   refused. They run without priority.
    /// - It usually refuses a session that is not at the computer, such as one over SSH.
    ///
    /// To give your user the priority from the system instead, so that RealtimeKit is not asked,
    /// allow an `rtprio` of 70 or more, for example with the line `@audio - rtprio 70` in a file in
    /// `/etc/security/limits.d/`, with the user in the `audio` group, and log in again.
    #[must_use]
    pub fn realtime_error(&self) -> Option<&Error> {
        self.realtime.as_ref()
    }

    /// Returns the plugin's editor, like [`Plugin::editor`](crate::Plugin::editor).
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        self.has_editor
            .then(|| Editor::new(&self.connection, self.id))
    }

    /// Sets a parameter. It never waits.
    ///
    /// The plugin gets the new value with the next block or
    /// [`Processor::flush`](crate::Processor::flush) you send, or a later one if more values wait
    /// than one carries. Until then the value is [pending](Self::pending), and
    /// [`value`](Self::value) already returns it. If you also [push](crate::Processor::push_param)
    /// a change of the same parameter for that block, the pushed one wins.
    ///
    /// The window of a VST 3 plugin or an Audio Unit shows the value at once, without a block. An
    /// Audio Unit takes no value from a flush: it stays pending until the next block.
    ///
    /// A VST 3 value goes to the plugin's controller first, on the server's main thread, and to the
    /// processing with the first block or flush you send after the controller has taken it. That
    /// takes a round trip to the server, so a block or flush sent right after this call does not
    /// have it, and it is longer while the plugin is busy on that thread, as when it opens its
    /// window. When you are not processing, [flush](crate::Processor::flush) and receive, and
    /// flush again until [`Report::ValuesTaken`](crate::Report::ValuesTaken) has a mark at least as
    /// great as this call's. Wait a little between flushes; an Audio Unit takes no value from a flush,
    /// so for one no flush ends the wait.
    ///
    /// While the controller is busy, up to 1,024 values wait for it in order, and one it refuses
    /// then leaves its parameter on the one given before it. Past that only the latest of each
    /// parameter is kept, and if that one is refused the parameter keeps what the plugin had before
    /// all of them.
    ///
    /// An [offline](crate::ProcessMode::Offline) block waits instead, so it has every value you set
    /// before it, or fails after 5 seconds: see
    /// [`recv_deadline`](crate::Processor::recv_deadline).
    ///
    /// So a set is heard once the plugin has taken it. What must be on time goes through the
    /// processor, with [`push_param`](crate::Processor::push_param), which waits for nothing.
    ///
    /// Returns the [`ValueMark`] of the write, as [`set_all`](Self::set_all) does.
    ///
    /// A CLAP plugin reports what your user turns in its window only with the next block or flush,
    /// which first gives it the values that wait. So a value you set while no block ran wins over a
    /// turn of the same knob made after it. Flush soon after setting to keep that window short.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::NotFound`]: the plugin had no parameter with this id when it was activated.
    /// - [`ErrorKind::Refused`]: the parameter is read-only.
    /// - [`ErrorKind::Malformed`]: the parameter has an invalid range.
    /// - [`ErrorKind::Gone`]: the server has ended.
    ///
    /// A VST 3 plugin can also reject the value later. You then get [`Notice::SetRefused`], and the
    /// plugin keeps the value it had: the refused one is never heard.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn set(&mut self, id: ParamId, value: Normalized) -> Result<ValueMark, Error> {
        self.check_server_running("set")?;
        let takes_values_at_once = takes_values_at_once(self.format());
        self.connection
            .record_values(self.id, takes_values_at_once, |send_to_controller| {
                let turn = self.values.store(id, value)?;
                let mark = self.values.new_written_mark();
                send_to_controller(mark, &[(id, value, turn)]);
                Ok(ValueMark::new(mark))
            })
    }

    /// Has the plugin pass its input to its output without processing it, or ends that.
    ///
    /// The plugin does this itself, so it can fade between the two and keep its latency. Keep
    /// sending it blocks while it is bypassed.
    ///
    /// For a CLAP or VST 3 plugin this [sets](Self::set) the [`bypass_param`](Self::bypass_param),
    /// and the reply has its answer already. An Audio Unit is asked to, and its saved state need
    /// not hold it: save it with your project and set it again.
    ///
    /// The reply fails with [`ErrorKind::Unsupported`] if the plugin has no bypass, an Audio Unit
    /// only when `bypass` is `true`. Your app can leave it out of the signal path instead. For a
    /// CLAP or VST 3 plugin it also fails as [`set`](Self::set) does.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # fn example(controller: &mut tutti_plugin_client::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// controller.set_bypass(true).wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_bypass(&mut self, bypass: bool) -> Reply<()> {
        match self.bypass_param {
            Some(id) => {
                let value = if bypass {
                    Normalized::MAX
                } else {
                    Normalized::MIN
                };
                ready(self.set(id, value).map(drop), Arc::clone(&self.connection))
            }
            None => self.connection.ask_for(self.id, Ask::SetBypass(bypass)),
        }
    }

    /// Asks whether the plugin is bypassed: what [`set_bypass`](Self::set_bypass) or your user in
    /// the plugin's window chose.
    ///
    /// The reply fails with [`ErrorKind::Unsupported`] if the plugin has no bypass. An Audio Unit
    /// does not say so: one without answers `false`.
    pub fn is_bypassed(&mut self) -> Reply<bool> {
        let pending = self
            .bypass_param
            .and_then(|id| self.values.lock_table().pending_of(id));
        match pending {
            Some(value) => ready(Ok(value.get() >= 0.5), Arc::clone(&self.connection)),
            None => self.connection.ask_for(self.id, Ask::IsBypassed),
        }
    }

    /// Returns the parameter that bypasses a CLAP or VST 3 plugin, for your user to automate. An
    /// Audio Unit has none.
    #[must_use]
    pub fn bypass_param(&self) -> Option<ParamId> {
        self.bypass_param
    }

    /// Returns every parameter, sorted by id, with what [`set`](Self::set) answers for it whatever
    /// the value: `Err` if it takes none.
    ///
    /// The refusals are those of the parameters the plugin had when it was activated. A VST 3
    /// plugin may still refuse a value of a parameter that is writable here.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &mut tutti_plugin_client::Controller) {
    /// for (id, writable) in controller.check_writable() {
    ///     if let Err(why) = writable {
    ///         println!("parameter {} takes no value: {why}", id.get());
    ///     }
    /// }
    /// # }
    /// ```
    pub fn check_writable(&mut self) -> Vec<(ParamId, Result<(), Error>)> {
        self.values.lock_table().writable()
    }

    /// Returns the values you have [set](Self::set) that the plugin has not received yet, sorted by
    /// id.
    ///
    /// A value leaves this list once the plugin has run the block or flush that brought it, which
    /// may be before you receive it. A value you [push](Processor::push_param) is listed from the
    /// send of its block until the plugin has run it, and not at all if the block fails.
    ///
    /// An automatable parameter of an Audio Unit is given to it by a block and not by a flush: in
    /// a server, a value set or restored stays listed until a block has run, though the unit may
    /// hold it already.
    ///
    /// For a VST 3 plugin this includes values your user changed in the plugin's window. The values
    /// of a state you have asked to [restore](Self::restore) are included from that call on, except
    /// those the plugin takes no value for. If the restore fails they leave the list, and those
    /// from before it are back. A value your user changes in the window while the plugin loads the
    /// state is in the list once the restore is answered.
    #[must_use]
    pub fn pending(&self) -> Vec<(ParamId, Normalized)> {
        self.values.lock_table().pending()
    }

    /// Asks for the current value of a parameter.
    ///
    /// If you have [set](Self::set) a value that the plugin has not received yet, the reply holds
    /// that value right away.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn value(&mut self, id: ParamId) -> Reply<Normalized> {
        let pending = self.values.lock_table().pending_of(id);
        match pending {
            Some(value) => ready(Ok(value), Arc::clone(&self.connection)),
            None => self.connection.ask_for(self.id, Ask::Value { id }),
        }
    }

    /// Asks for the plugin's parameters as they are now, like
    /// [`Plugin::params`](crate::Plugin::params).
    pub fn params(&mut self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.connection.ask_for(self.id, Ask::Params)
    }

    /// Asks for the text the plugin shows for a value, such as `-6.0 dB`.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Reply<String> {
        let ask = Ask::ValueToText { id, value };
        self.connection.ask_for(self.id, ask)
    }

    /// Asks the plugin what value a text such as `-6.0 dB` stands for.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn text_to_value(&mut self, id: ParamId, text: &str) -> Reply<Normalized> {
        let text = Cow::Borrowed(text);
        let ask = Ask::TextToValue { id, text };
        self.connection.ask_for(self.id, ask)
    }

    /// Converts a normalized value to the plugin's own scale, such as decibels or hertz.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn to_plain(&mut self, id: ParamId, value: Normalized) -> Reply<f64> {
        let ask = Ask::ToPlain { id, value };
        self.connection.ask_for(self.id, ask)
    }

    /// Converts a value on the plugin's own scale to a normalized one, between 0 and 1.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn to_normalized(&mut self, id: ParamId, plain: f64) -> Reply<Normalized> {
        let ask = Ask::ToNormalized { id, plain };
        self.connection.ask_for(self.id, ask)
    }

    /// Sets several values at once, in one message to the server: all of them, or none if one
    /// cannot be set.
    ///
    /// The values reach the plugin in the order you give them, with the next block or flush, VST 3
    /// ones once its controller took them, as for [`set`](Self::set): a
    /// block or flush carries at most as many as the [`Capacity`](crate::Capacity) says, so more
    /// take several. A [`Report::ValuesTaken`](crate::Report::ValuesTaken) with a mark at least as
    /// great follows once the plugin has them all, as for [`value_mark`](Self::value_mark).
    ///
    /// # Errors
    ///
    /// Those of [`set`](Self::set). A value that a VST 3 plugin rejects later is reported as for
    /// `set`, and the others are set.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use tutti_plugin_client::{Controller, Error, ParamId};
    /// # use tutti_plugin_client::tutti_units::Normalized;
    /// # fn example(controller: &mut Controller) -> Result<(), Error> {
    /// let values = [(ParamId::new(0), Normalized::MIN), (ParamId::new(1), Normalized::MAX)];
    /// let given = controller.set_all(&values)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_all(&mut self, values: &[(ParamId, Normalized)]) -> Result<ValueMark, Error> {
        self.check_server_running("set_all")?;
        let takes_values_at_once = takes_values_at_once(self.format());
        self.connection
            .record_values(self.id, takes_values_at_once, |send_to_controller| {
                let (mark, written) = self.values.store_values(values)?;
                send_to_controller(mark, &written);
                Ok(ValueMark::new(mark))
            })
    }

    /// Returns a mark for everything given to the plugin so far, and gives it nothing.
    ///
    /// A [`Report::ValuesTaken`](crate::Report::ValuesTaken) with a mark at least as great follows
    /// a block or [flush](Processor::flush), sent after this call, that the plugin runs and that
    /// leaves no value waiting for it, one given later included. One may not be enough, so keep
    /// sending until the `ValuesTaken` comes. The plugin then has what was pushed to the blocks
    /// sent before, and what it reported while it took them came before the `ValuesTaken`.
    ///
    /// A block carries at most as many values as the [`Capacity`](crate::Capacity) says, and
    /// pushed changes and modulations take of the same room: an app that fills
    /// [`param_changes`](crate::Capacity::param_changes) in every block gets no `ValuesTaken`
    /// while a value waits. So leave room, or send a flush.
    ///
    /// For a VST 3 plugin, only a block or flush sent once the plugin's controller has taken what
    /// was set counts, as for [`set`](Self::set): one sent right after this call does not. An
    /// offline one waits for that.
    ///
    /// An Audio Unit has a value when the server has set it, and hears it in the next block. Its
    /// `ValuesTaken` waits for no block to take the value, only for a block or flush to have
    /// arrived.
    ///
    /// A [`restore`](Self::restore) and a [preset load](Self::load_preset) are the exception. No
    /// `ValuesTaken` for a later mark comes until the reply has arrived, however many blocks are
    /// sent, and they drop the values set before them: the `ValuesTaken` then does not say that
    /// the plugin has those.
    ///
    /// Use it to learn when the plugin has caught up with values pushed with a block, with
    /// [`Processor::push_param`](crate::Processor::push_param), which have no mark of their own.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Gone`] if the server has ended.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use std::time::{Duration, Instant};
    /// # use tutti_plugin_client::{Controller, Output, Processor, Report, Reports};
    /// # fn example(
    /// #     controller: &mut Controller,
    /// #     processor: &mut Processor<f32>,
    /// #     reports: &mut Reports,
    /// #     out: &mut Output,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// let given = controller.value_mark()?;
    /// let mut is_caught_up = false;
    /// while !is_caught_up {
    ///     // While no audio plays; a block does the same.
    ///     processor.flush()?;
    ///     let deadline = Instant::now() + Duration::from_secs(1);
    ///     processor.recv_deadline(deadline, &mut [], out)?;
    ///     while let Some(report) = reports.try_next() {
    ///         is_caught_up |= matches!(report, Report::ValuesTaken(mark) if mark >= given);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn value_mark(&mut self) -> Result<ValueMark, Error> {
        self.check_server_running("value_mark")?;
        let takes_values_at_once = takes_values_at_once(self.format());
        self.connection
            .record_values(self.id, takes_values_at_once, |send_to_controller| {
                let mark = self.values.new_written_mark();
                // A server that gives its own controller each value reports no mark it was not told.
                if takes_values_at_once {
                    send_to_controller(mark, &[]);
                }
                Ok(ValueMark::new(mark))
            })
    }

    /// Fails with [`ErrorKind::Gone`] once the server has ended.
    fn check_server_running(&self, call: &str) -> Result<(), Error> {
        if self.has_ended.load(Ordering::Acquire) || self.connection.is_over() {
            return Err(Error::new(
                ErrorKind::Gone,
                format!("{call}: the server has ended"),
            ));
        }
        Ok(())
    }

    /// Returns a [`ValueSetter`], which sets values as this does, from any thread.
    ///
    /// It is for whoever has the values while no block runs: the values go to the plugin with a
    /// [`flush`](Processor::flush) of its processor's.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use tutti_plugin_client::{Controller, ParamId};
    /// # use tutti_plugin_client::tutti_units::Normalized;
    /// # fn example(controller: &mut Controller) {
    /// let setter = controller.setter();
    /// std::thread::spawn(move || setter.set_all(&[(ParamId::new(0), Normalized::MAX)]));
    /// # }
    /// ```
    #[must_use]
    pub fn setter(&self) -> ValueSetter {
        ValueSetter {
            connection: Arc::downgrade(&self.connection),
            id: self.id,
            takes_values_at_once: takes_values_at_once(self.format()),
            values: Arc::clone(&self.values),
            has_ended: Arc::clone(&self.has_ended),
        }
    }

    /// Asks for every value the plugin has. The answer comes among its
    /// [`Reports`](crate::Reports), as [`Report::ValuesRead`](crate::Report::ValuesRead) with the
    /// mark this returns, after every change the plugin reported before the values were read.
    ///
    /// Use it after a [`Notice::ParamsChanged`](crate::Notice::ParamsChanged) that says values
    /// changed, such as when a preset is loaded in the plugin's window, and after
    /// [`Report::Lost`](crate::Report::Lost).
    ///
    /// A reading that fails is reported too, with its error. No report comes once
    /// [`Report::Ended`](crate::Report::Ended) has, or after the plugin was dropped or closed. A
    /// later reading may take the place of this one in [`Reports`](crate::Reports), so wait for a
    /// mark of this one or greater.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Gone`] if the server has ended.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use tutti_plugin_client::{Controller, Error, Report, Reports};
    /// # fn example(controller: &mut Controller, reports: &mut Reports) -> Result<(), Error> {
    /// let asked = controller.read_values()?;
    /// while let Some(report) = reports.try_next() {
    ///     if let Report::ValuesRead { at, values } = report {
    ///         assert!(at >= asked);
    ///         println!("{:?}", values?);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn read_values(&mut self) -> Result<ValueMark, Error> {
        self.check_server_running("read_values")?;
        let mark = ValueMark::new(next_mark());
        let before = self.values.lock_table().snapshot();
        let values = Arc::clone(&self.values);
        let reports = Arc::clone(&self.reports);
        let merged = move |mut read: Vec<(ParamId, Normalized)>| {
            let set = values.lock_table();
            // Not those the plugin has something newer than by now.
            let before = set.pending_of_snapshot(&before, |slot| set.table_turn(slot));
            merge_values(&mut read, before);
            merge_values(&mut read, set.pending());
            read
        };
        let answered = move |answer: Result<Answer, Error>| {
            let read = answer.and_then(|answer| match answer {
                Answer::Values(read) => Ok(merged(read)),
                _ => Err(another("read_values")),
            });
            reports.push(Report::ValuesRead {
                at: mark,
                values: read,
            });
            Ok(())
        };
        // The answer is the report, pushed on the reader's thread in the order of the notices.
        drop(self.connection.ask(self.id, Ask::ReadValues, answered));
        Ok(mark)
    }

    /// Returns the plugin's tail as the server last reported it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &tutti_plugin_client::Controller) {
    /// println!("tail: {:?}", controller.tail());
    /// # }
    /// ```
    #[must_use]
    pub fn tail(&self) -> Tail {
        self.reports.tail()
    }

    /// Returns how often something went wrong on the plugin's main thread, as the server last
    /// reported.
    #[must_use]
    pub fn counts(&self) -> ControllerCounts {
        self.connection.counts(self.id)
    }

    /// Asks for the names the plugin gives to notes, like
    /// [`Plugin::note_names`](crate::Plugin::note_names).
    ///
    /// For VST 3, choosing another program raises no notice: ask again after you do. A program you
    /// [set](Self::set) counts at once, one you push to a block after the block has run.
    pub fn note_names(&mut self) -> Reply<Vec<NoteName>> {
        self.connection.ask_for(self.id, Ask::NoteNames)
    }

    /// Asks for the pages of parameters the plugin puts on the eight knobs of a hardware
    /// controller, like [`Plugin::control_pages`](crate::Plugin::control_pages).
    pub fn control_pages(&mut self) -> Reply<Vec<ControlPage>> {
        self.connection.ask_for(self.id, Ask::ControlPages)
    }

    /// Tells the plugin what your app does with the automation of a parameter, to show in its
    /// window. A `color` is the one to show it in.
    ///
    /// Call it when it changes. The plugin does not save it, and may forget it when it is
    /// deactivated: say it again after you activate the plugin.
    ///
    /// The reply fails with [`ErrorKind::NotFound`] if the
    /// plugin had no parameter with this id when it was activated, and with
    /// [`ErrorKind::Unsupported`] if the plugin does
    /// not show automation, as no Audio Unit does. A VST 3 plugin can also answer
    /// [`ErrorKind::Refused`]. A VST 3 plugin is told of
    /// all its parameters together and of no colour: that automation is read while one is
    /// [`Playing`](AutomationState::Playing), and written while one is
    /// [`Recording`](AutomationState::Recording).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_plugin_client::{AutomationState, Controller, ParamId};
    ///
    /// # fn example(controller: &mut Controller, id: ParamId) -> Result<(), Box<dyn std::error::Error>> {
    /// controller
    ///     .show_automation(id, AutomationState::Playing, None)
    ///     .wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn show_automation(
        &mut self,
        id: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    ) -> Reply<()> {
        let ask = Ask::ShowAutomation {
            param: id,
            state,
            color,
        };
        self.connection.ask_for(self.id, ask)
    }

    /// Tells the plugin which knob of a hardware controller changes a parameter, to show in its
    /// window. `None` is no knob.
    ///
    /// Call it when it changes. The plugin does not save it.
    ///
    /// The reply fails with [`ErrorKind::NotFound`] if the
    /// plugin had no parameter with this id when it was activated, with
    /// [`ErrorKind::Unsupported`] if the plugin does
    /// not show it, which only a CLAP plugin can, and with
    /// [`ErrorKind::InvalidInput`] if a text holds a
    /// NUL byte.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_plugin_client::{ControlMapping, Controller, ParamId};
    ///
    /// # fn example(controller: &mut Controller, id: ParamId) -> Result<(), Box<dyn std::error::Error>> {
    /// let mapping = ControlMapping {
    ///     label: Some("K1".into()),
    ///     description: Some("Knob 1".into()),
    ///     color: None,
    /// };
    /// controller
    ///     .show_mapping(id, Some(&mapping))
    ///     .wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn show_mapping(&mut self, id: ParamId, mapping: Option<&ControlMapping>) -> Reply<()> {
        let ask = Ask::ShowMapping {
            param: id,
            mapping: mapping.map(Cow::Borrowed),
        };
        self.connection.ask_for(self.id, ask)
    }

    /// Asks for the programs you can choose among, like
    /// [`Plugin::programs`](crate::Plugin::programs).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # fn example(controller: &mut tutti_plugin_client::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// let lists = controller.programs().wait_timeout(Duration::from_secs(10))?;
    /// if let Some((list, program)) = lists.first().and_then(|list| Some((list, list.programs.get(1)?))) {
    ///     controller.set(list.param, program.value)?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn programs(&mut self) -> Reply<Vec<ProgramList>> {
        self.connection.ask_for(self.id, Ask::Programs)
    }

    /// Asks for the plugin's entries for a menu your app opens, like
    /// [`Plugin::menu_items`](crate::Plugin::menu_items).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # fn example(controller: &mut tutti_plugin_client::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// let entries = controller.menu_items(None).wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn menu_items(&mut self, param: Option<ParamId>) -> Reply<Vec<MenuItem>> {
        self.connection.ask_for(self.id, Ask::MenuItems { param })
    }

    /// Does what an entry of one of the plugin's menus says, like
    /// [`Plugin::run_menu_item`](crate::Plugin::run_menu_item). The plugin can keep playing. It
    /// has [no time limit](crate::Timeouts#a-plugins-menu-items).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// # use tutti_plugin_client::{Controller, MenuAction};
    /// # fn example(
    /// #     controller: &mut Controller,
    /// #     picked: MenuAction,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// // `picked` is the action of the entry your user picked in your menu.
    /// controller.run_menu_item(picked).wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn run_menu_item(&mut self, action: MenuAction) -> Reply<()> {
        self.connection.ask_for(self.id, Ask::RunMenuItem(action))
    }

    /// Tells the plugin the name and colour of the track it is on, like
    /// [`Plugin::set_track`](crate::Plugin::set_track).
    ///
    /// See [`Plugin::set_track`](crate::Plugin::set_track) for an example.
    pub fn set_track(&mut self, track: &TrackInfo) -> Reply<()> {
        self.connection
            .ask_for(self.id, Ask::SetTrack(Cow::Borrowed(track)))
    }

    /// Asks for the plugin's state. The plugin can keep playing.
    ///
    /// Values that are [pending](Self::pending) at this moment are in [`State::pending`]. If a
    /// [restore](Self::restore) is unanswered, the state is the one it leaves: its values are among
    /// them if it succeeds, and those from before it if it fails.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn save(&mut self, purpose: StatePurpose) -> Reply<State> {
        let before = self.values.lock_table().snapshot();
        let values = Arc::clone(&self.values);
        self.connection
            .ask(self.id, Ask::Save(purpose), move |answer| {
                let Answer::Saved { mut state, turns } = answer? else {
                    return Err(another("save"));
                };
                let has = |slot: usize| turns.get(slot).copied().unwrap_or(0);
                let pending = values.lock_table().pending_of_snapshot(&before, has);
                merge_values(&mut state.pending, pending);
                Ok(state)
            })
    }

    /// Restores a state that was saved earlier. The plugin can keep playing.
    ///
    /// The state replaces everything set before: values that were still [pending](Self::pending)
    /// are discarded, and the ones in [`State::pending`] go with the state, to be set as soon as
    /// the plugin has it. A value you set after this call wins over them.
    ///
    /// A value your user changes in the plugin's window is replaced if the plugin had not begun to
    /// load the state. One changed while it loads wins over the state, but not over
    /// [`State::pending`]. One changed after that wins over both.
    ///
    /// An edit the plugin makes while it loads the state is reported, and then replaced by the
    /// value [`State::pending`] has for that parameter, if it has one.
    ///
    /// The reply holds the values of [`State::pending`] that could not be set, each with the
    /// reason.
    ///
    /// If this fails, the values that were pending before still are.
    ///
    /// A value you [push](crate::Processor::push_param) while the restore is unanswered reaches
    /// the plugin again after the state, with the first block or flush you send once the reply is
    /// there. If you deactivate before that, it is dropped.
    ///
    /// # Blocks processed meanwhile
    ///
    /// The server loads the state while its audio thread goes on with the blocks you send, and a
    /// block it runs during the load may play the old state, the restored one or a part of each.
    /// The first block or flush it runs after the load gives the plugin the values of
    /// [`State::pending`], as many as [`Capacity::param_changes`](crate::Capacity::param_changes)
    /// has room for, and the ones after it the rest. They are [pending](Self::pending) from this
    /// call until the plugin has run the block or flush that brings them, and a
    /// [`save`](Self::save) asked for before the reply is there has them.
    ///
    /// The load waits for the block that runs. If that block takes longer than two seconds, the
    /// load goes on, and the plugin can end with a value from before the state: you then get
    /// [`Notice::ParamsChanged`], so read the values again. The server waits on the thread that
    /// serves its requests: for that long it answers none, about this plugin or another.
    ///
    /// An Audio Unit has one value for its window and its audio, and the server sets them on it as
    /// soon as the state is loaded: it plays with them, and no block brings them to it again. A
    /// flush gives a unit nothing, so for it they are pending until a block has come back.
    ///
    /// To have no block play the state without its values,
    /// [receive](crate::Processor::recv_deadline) the block that is out, then
    /// [send](crate::Processor::send) and [flush](crate::Processor::flush) none from before this
    /// call until the reply is there. Or [deactivate](Self::deactivate), restore the inactive
    /// plugin, activate it again and set the values before the first block.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    pub fn restore(
        &mut self,
        state: &State,
        purpose: StatePurpose,
    ) -> Reply<Vec<(ParamId, Error)>> {
        // The values of the state go with it: the server sets them as soon as the plugin has it.
        let pending = state.pending.clone();
        let ask = |turn| Ask::Restore(Cow::Borrowed(state), purpose, turn);
        self.replace_values(ask, pending, |refused| refused)
    }

    /// Has a CLAP plugin or an Audio Unit load a preset while it is active, like
    /// [`Plugin::load_preset`](crate::Plugin::load_preset).
    ///
    /// The preset replaces everything set before: values that were still [pending](Self::pending)
    /// are discarded. A value you set in the meantime wins over the preset's, and is sent after the
    /// answer.
    ///
    /// If this fails, the values that were pending before still are.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::PresetLocation;
    ///
    /// # fn example(controller: &mut tutti_plugin_client::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// // A preset built into the plugin.
    /// let mut reply = controller.load_preset(PresetLocation::Plugin, Some("warm-pad"));
    /// reply.wait_timeout(Duration::from_secs(10))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load_preset(
        &mut self,
        location: impl Into<PresetLocation>,
        key: Option<&str>,
    ) -> Reply<()> {
        let location = location.into();
        let ask = |turn| Ask::LoadPreset {
            location: Cow::Owned(location),
            key: key.map(Cow::Borrowed),
            turn,
        };
        self.replace_values(ask, Vec::new(), |_| ())
    }

    /// Asks for a call that replaces the plugin's values: those set before it are dropped, and
    /// `pending` are set when it has succeeded. `done` is given those of them the plugin takes no
    /// value for. If the call fails, the values from before it stand again.
    fn replace_values<'a, T: Send + 'static>(
        &mut self,
        ask: impl FnOnce(u64) -> Ask<'a>,
        pending: Vec<(ParamId, Normalized)>,
        done: impl FnOnce(Vec<(ParamId, Error)>) -> T + Send + 'static,
    ) -> Reply<T> {
        let (number, turn) = self.values.begin_restore(pending);
        let ask = ask(turn);
        let values = Arc::clone(&self.values);
        let name = ask.name();
        let takes_values_at_once = takes_values_at_once(self.format());
        let (id, connection) = (self.id, Arc::downgrade(&self.connection));
        self.connection.ask(self.id, ask, move |answer| {
            let replaced = match answer {
                Ok(Answer::Replaced { refused }) => Ok(refused),
                Ok(_) => Err(another(name)),
                Err(error) => Err(error),
            };
            // Nothing is told the server here: it has every value set since the call was asked,
            // behind the call, and a value told again would replace what its user did after it.
            let refused = replaced.as_ref().ok().map(Vec::as_slice);
            let restore_result = values.lock_table().finish_restore(number, refused);
            if restore_result.has_written {
                let mark = values.new_written_mark();
                // The mark alone: a block that carries it says no more than the server was told,
                // and an offline one waits for that.
                if takes_values_at_once && let Some(connection) = connection.upgrade() {
                    connection.record_values(id, true, |send_to_controller| {
                        send_to_controller(mark, &[]);
                    });
                }
            }
            drop(restore_result.restore_guard);
            replaced.map(done)
        })
    }

    /// Stops the plugin but keeps it loaded, for example to activate it again with another sample
    /// rate.
    ///
    /// This takes the processor back, so the plugin cannot be deactivated while your audio thread
    /// is still using it. The reply holds the inactive plugin, and any parameter values and notices
    /// that were still waiting.
    ///
    /// A CLAP plugin that asked for a flush while it was active is flushed first, also if you have
    /// run a block or a flush since.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the processor belongs to another plugin. The error holds both
    ///   halves, and is there at once.
    /// - [`ErrorKind::Gone`]: the server or the plugin has ended, so there is nothing to give back.
    ///   [`Server::exit_status`](crate::Server::exit_status) says whether it was the server.
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    #[expect(
        clippy::result_large_err,
        reason = "the failure gives both halves back"
    )]
    pub fn deactivate<F: Float>(mut self, processor: Processor<F>) -> Deactivate<F> {
        let connection = Arc::clone(&self.connection);
        if processor.instance() != self.id {
            let error = Error::new(
                ErrorKind::InvalidInput,
                "deactivate: the processor belongs to another plugin",
            );
            return connection.refused_reply((self, processor), error);
        }
        // A late answer that has arrived may say a value was taken.
        processor.end();
        let values = Arc::clone(&self.values);
        let (id, identity, editor) = (self.id, Arc::clone(&self.identity), self.has_editor);
        self.mark_ended();
        connection.remove_tracker(id);
        self.reports.rewrite_notices_until(u64::MAX, |notice| {
            (!matches!(notice, Notice::TailChanged(_))).then(|| notice.clone())
        });
        let weak_connection = Arc::downgrade(&connection);
        // The server may never have had a value that goes with a block alone: every CLAP value,
        // and for another format one pushed into a block. Every other value it has been told, and
        // it knows better what has replaced one.
        let pending = match self.identity.plugin_id.format() {
            Format::Clap => self.values.lock_table().pending_with_turns(),
            _ => self.values.lock_table().pushed_with_turns(),
        };
        let sent = pending.clone();
        let ask = Ask::Deactivate { pending };
        connection.ask_with_handles(id, ask, Vec::new(), move |answer| {
            let Answer::Deactivated {
                stop_error,
                pending: mut theirs,
            } = answer.map_err(lost)?
            else {
                return Err(lost(another("deactivate")));
            };
            let connection = weak_connection.upgrade().ok_or_else(|| {
                lost(Error::new(
                    ErrorKind::Gone,
                    "deactivate: the server was dropped",
                ))
            })?;
            // Read here, after the answers to the restores asked for before.
            // But for the values the ask carried: the server has said of each whether it is still
            // pending, which it is not where the plugin's flush at the deactivation replaced it.
            let mine = values.lock_table().pending_with_turns();
            let mine = mine.into_iter().filter(|value| !sent.contains(value));
            merge_values(
                &mut theirs,
                mine.map(|(id, value, _)| (id, value)).collect(),
            );
            let mut deactivated = Deactivated::new(Plugin::new(connection, id, identity, editor));
            deactivated.stop_error = stop_error;
            deactivated.pending = theirs;
            Ok(deactivated)
        })
    }

    /// Stops the plugin, closes it and frees its resources.
    ///
    /// This takes the processor back, so the plugin cannot be closed while your audio thread is
    /// still using it. You do not have to wait for the reply: the plugin is closed anyway.
    ///
    /// # Errors
    ///
    /// The same as [`deactivate`](Self::deactivate).
    ///
    /// See [`Controller`]'s [examples](Controller#examples).
    #[expect(
        clippy::result_large_err,
        reason = "the failure gives both halves back"
    )]
    pub fn close<F: Float>(mut self, processor: Processor<F>) -> Close<F> {
        let connection = Arc::clone(&self.connection);
        if processor.instance() != self.id {
            let error = Error::new(
                ErrorKind::InvalidInput,
                "close: the processor belongs to another plugin",
            );
            return connection.refused_reply((self, processor), error);
        }
        drop(processor);
        let id = self.id;
        self.mark_ended();
        let reply = connection.ask_with_handles(id, Ask::Close, Vec::new(), |answer| match answer
            .map_err(lost)?
        {
            Answer::Closed(closed) => Ok(closed),
            _ => Err(lost(another("close"))),
        });
        connection.remove(id);
        reply
    }

    /// The activation is over: the processor answers `Gone`, and the drop has nothing left to do.
    fn mark_ended(&mut self) {
        self.has_ended.store(true, Ordering::Release);
        self.open = false;
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        if self.open {
            self.mark_ended();
            drop(
                self.connection
                    .ask(self.id, Ask::Abandon, |answer| answer.map(drop)),
            );
            self.connection.remove(self.id);
        }
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("id", &self.id)
            .field("format", &self.format())
            .finish_non_exhaustive()
    }
}

/// Sets an active plugin's values from any thread, as [`Controller::set_all`] does.
///
/// Made by [`Controller::setter`]. It does not keep the server running. Its calls take a lock, so
/// they are not for your audio thread.
#[derive(Clone)]
pub struct ValueSetter {
    connection: Weak<Connection>,
    id: InstanceId,
    takes_values_at_once: bool,
    values: Arc<SharedValues>,
    has_ended: Arc<AtomicBool>,
}

impl ValueSetter {
    /// Sets several values at once: all of them, or none if one cannot be set.
    ///
    /// # Errors
    ///
    /// Those of [`Controller::set`], and [`ErrorKind::Gone`] once the plugin is deactivated or
    /// its server has ended.
    ///
    /// See [`Controller::setter`]'s [examples](Controller::setter).
    pub fn set_all(&self, values: &[(ParamId, Normalized)]) -> Result<ValueMark, Error> {
        let connection = self.connection.upgrade();
        let is_active = |connection: &Arc<Connection>| {
            !self.has_ended.load(Ordering::Acquire) && !connection.is_over()
        };
        let Some(connection) = connection.filter(is_active) else {
            return Err(Error::new(
                ErrorKind::Gone,
                "set: the plugin is not active any more",
            ));
        };
        connection.record_values(self.id, self.takes_values_at_once, |send_to_controller| {
            let (mark, written) = self.values.store_values(values)?;
            send_to_controller(mark, &written);
            Ok(ValueMark::new(mark))
        })
    }
}

impl fmt::Debug for ValueSetter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValueSetter")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}
