use crate::automation::not_shown;
use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::turn_table::{Blocks, TurnTable};

use crate::plugin::{Carried, Identity};
use crate::reports::{Reporting, ValueProgress};
use tutti_buffers::Float;
use tutti_plugin_db::PluginId;
use tutti_plugin_types::Report;
use tutti_plugin_types::{
    Activation, AutomationState, Closed, ControlMapping, ControlPage, ControllerCounts,
    Deactivated, Error, ErrorKind, Failed, InstanceId, MenuAction, MenuItem, NoteName, Notice,
    ParamId, ParamInfo, ParamRange, PluginSource, PresetLocation, ProgramList, State, StatePurpose,
    TrackInfo,
};
use tutti_units::{Losses, Normalized, Tail};

use crate::bypass::no_bypass;
use crate::editor::{EditorBinding, ResizeAnswer};
use crate::edits::Edits;
use crate::format::{FormatPlugin, Loaded, each_format};
use crate::menu::Menus;
use crate::notices::PendingNotices;
use crate::open_gestures::OpenGestures;
use crate::param_sender::{Param, ParamSender};
use crate::processor::encode_tail;
use crate::run_loop::RunLoopBinding;
use crate::{Plugin, Processor};

/// What the plugin answered for a parameter's value.
pub(crate) struct ValueReading {
    pub(crate) value: Normalized,
    /// The answer was outside the parameter's range.
    pub(crate) clamped: bool,
}

impl ValueReading {
    /// The answer `plain`, brought to the nearer end of `range` when it is outside, and NaN to 0.
    pub(crate) fn new(range: &ParamRange, plain: f64) -> Self {
        Self {
            value: range.normalize_clamped(plain),
            clamped: !range.contains(plain),
        }
    }
}

/// Where a value that the main thread set is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueDelivery {
    /// The plugin has it.
    Applied,
    /// The plugin gets it with the next block or flush.
    WithNextBlock,
}

/// What a format does on the main thread for one activation: its half of [`Controller`].
pub(crate) trait ControllerBinding {
    /// Deactivates the plugin, or hands the binding back.
    fn deactivate(
        self: Box<Self>,
    ) -> Result<Deactivated<Loaded>, Failed<Box<dyn ControllerBinding>>>;

    /// Ends the plugin without waiting, or hands the binding back.
    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>>;

    /// The parameters the plugin lists now.
    fn params(&mut self) -> Vec<Result<ParamInfo, Error>>;

    /// Frees what counts a gesture as open on each of `ids`, whose editor has ended.
    fn end_gestures(&mut self, ids: &[ParamId]);

    /// The gestures [`end_gestures`](Self::end_gestures) ended since the last call, each with its
    /// number. Only a format whose gestures have numbers gives any.
    fn take_ended_gestures(&mut self) -> Vec<(ParamId, u32)> {
        Vec::new()
    }

    /// Does what the main thread owes a value set in `slot`. An error means the value is not set.
    fn send(
        &mut self,
        slot: usize,
        param: Param,
        value: Normalized,
    ) -> Result<ValueDelivery, Error>;

    /// The error [`send`](Self::send) answers for the parameter in `slot` whatever the value.
    fn refusal(&mut self, _slot: usize) -> Result<(), Error> {
        Ok(())
    }

    /// The plugin's own value of the parameter in `slot`.
    fn reading(&mut self, slot: usize) -> Result<ValueReading, Error>;

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error>;

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error>;

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error>;

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error>;

    /// Takes what the plugin raised since the last take, as flags. The VST 3 tail is read here, and
    /// a change of it is one of them.
    fn take_raised(&mut self) -> PendingNotices;

    /// Takes what a CLAP plugin said of its parameters alone. The rest stays for
    /// [`take_raised`](Self::take_raised), and the app is not woken again before that.
    fn take_param_rescan(&mut self) -> PendingNotices {
        PendingNotices::default()
    }

    /// The plugin has been given something newer in `slot` than the value last sent to it: an edit
    /// back to that one is an edit.
    fn forget_sent_value(&mut self, _slot: usize) {}

    /// Takes the edits the plugin's user made since the last call.
    fn take_edits(&mut self) -> Edits {
        Edits::default()
    }

    /// Whether the plugin's controller is an object apart from its processor, as VST 3's edit
    /// controller is. Its [edits](Self::take_edits) then carry values the processor still needs, so
    /// they are read before a value is set, and the newer of the two is what the processor is given
    /// last. Its own value of a parameter includes what [`send`](Self::send) told it, so after a
    /// values change it is newer than a value still waiting for the processor.
    fn separate_controller(&self) -> bool {
        false
    }

    /// The plugin's names for notes.
    fn note_names(&mut self) -> Result<Vec<NoteName>, Error>;

    /// The programs the plugin's parameters choose among.
    fn programs(&mut self) -> Result<Vec<ProgramList>, Error>;

    /// The plugin's pages for a hardware controller.
    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error>;

    /// Has the plugin show what the app does with the automation of `id`, one of its parameters.
    fn show_automation(
        &mut self,
        _id: ParamId,
        _state: AutomationState,
        _color: Option<RGBA8>,
    ) -> Result<(), Error> {
        Err(not_shown("show_automation"))
    }

    /// Has the plugin show which hardware knob changes `id`, one of its parameters.
    fn show_mapping(&mut self, _id: ParamId, _: Option<&ControlMapping>) -> Result<(), Error> {
        Err(not_shown("show_mapping"))
    }

    /// Has the plugin load the preset `key` of `location` itself.
    fn load_preset(&mut self, location: &PresetLocation, key: Option<&str>) -> Result<(), Error>;

    /// Bypasses a plugin that has no parameter for it.
    fn set_bypass(&mut self, _bypass: bool) -> Result<(), Error> {
        Err(no_bypass("set_bypass"))
    }

    /// Whether a plugin that has no parameter for it is bypassed.
    fn is_bypassed(&mut self) -> Result<bool, Error> {
        Err(no_bypass("is_bypassed"))
    }

    /// Gives the plugin the track it is on.
    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error>;

    /// The plugin's items for a menu of `param`, their actions of the menu `number`.
    fn menu_items(&mut self, param: Option<ParamId>, number: u64) -> Result<Vec<MenuItem>, Error>;

    /// Runs `action`, of a menu `menus` has checked is there.
    fn run_menu_item(&mut self, action: MenuAction, menus: &Menus) -> Result<(), Error>;

    /// The plugin's state, with nothing pending: the layer's own values are not the binding's.
    fn save_state(&mut self, purpose: StatePurpose) -> Result<State, Error>;

    /// Whether `state` has parts this plugin takes. The plugin is given none of them.
    fn check_state(&mut self, state: &State) -> Result<(), Error>;

    /// Gives the plugin the bytes of `state`, which [`check_state`](Self::check_state) passed.
    fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error>;

    /// The main-thread call a CLAP plugin asks for with `request_callback`.
    fn on_main_thread(&mut self) {}

    /// Tells the plugin's controller the values its processor was given or wrote in the blocks
    /// since the last call, where the controller does not hear of them itself. One older than what
    /// `sender` has is not told.
    fn send_values_to_controller(&mut self, _sender: &ParamSender) {}

    /// The plugin's tail now.
    fn tail(&mut self) -> Tail;

    /// The binding's counts of the main side. [`ControllerCounts::values_clamped`] is the layer's
    /// own.
    fn counts(&self) -> ControllerCounts;

    /// What an [`Editor`](crate::Editor) calls.
    fn editor(&mut self) -> &mut dyn EditorBinding;

    /// What a [`RunLoop`](crate::RunLoop) calls.
    fn run_loop(&mut self) -> &mut dyn RunLoopBinding;

    /// The binding's plugin, of the type its format has.
    fn plugin(&mut self) -> &mut dyn Any;

    fn name(&self) -> &str;

    fn vendor(&self) -> Option<&str>;

    fn version(&self) -> Option<&str>;
}

/// The main-thread half of an active plugin.
///
/// Use it to change parameters, save and restore the state, open the plugin's window, and find out
/// what the plugin wants from your app. The other half, the [`Processor`], makes
/// the audio. You get both from [`Plugin::activate`](crate::Plugin::activate).
///
/// When you are done, stop your audio callback and call [`close`](Self::close) with the processor.
/// Dropping the controller also ends the plugin, but first waits for a block that is still being
/// processed.
///
/// A controller must stay on the thread that loaded the plugin, so this type is not `Send`.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_host::{Controller, Processor, StatePurpose};
/// use tutti_plugin_host::tutti_units::Normalized;
///
/// # fn example(
/// #     mut controller: Controller,
/// #     processor: Processor<f32>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// // Turn the first parameter all the way up.
/// if let Some(Ok(param)) = controller.params()?.first() {
///     controller.set(param.id(), Normalized::new(1.0).unwrap())?;
/// }
///
/// let state = controller.save(StatePurpose::Project)?;
/// controller.close(processor)?;
/// # let _ = state;
/// # Ok(())
/// # }
/// ```
pub struct Controller {
    /// The trait object has no `Send` or `Sync` bound, so a [`Controller`] is neither, whatever
    /// format is on.
    pub(crate) binding: Box<dyn ControllerBinding>,
    /// Boxed so that a [`Controller`] moves and is handed back at a small size.
    pub(crate) inner: Box<Inner>,
    pub(crate) resize: ResizeAnswer,
}

/// What the layer keeps of an activation.
pub(crate) struct Inner {
    pub(crate) menus: Menus,
    activation: Activation,
    instance: InstanceId,
    identity: Rc<Identity>,
    pub(crate) sender: ParamSender,
    /// In a plugin server, the turn of the last request heard from the client: see
    /// [`Controller::heard`].
    pub(crate) heard: Option<u64>,
    /// The plugin is in a call, during which its edits are older than any request the server has
    /// not heard.
    pub(crate) is_in_call: bool,
    /// What the plugin had of each parameter, in slot order, as the call began.
    pub(crate) had_at_call: Vec<u64>,
    /// The call is a load, whose turn [`heard`](Self::heard) is.
    pub(crate) is_loading: bool,
    pub(crate) values_clamped: u64,
    /// The notices dropped for want of room since the plugin was loaded, but for those still
    /// counted in [`notices`](Self::notices).
    pub(crate) notices_lost: Losses,
    /// The tail the processor answers its blocks by, where the format says nothing.
    pub(crate) tail: Arc<AtomicU64>,
    /// The flags taken and not yet returned.
    pub(crate) notices: PendingNotices,
    /// The plugin has asked for a flush in this activation, which the deactivation then runs: a
    /// flush too many does no harm, and no block is taken to have answered the request.
    pub(crate) is_flush_asked: bool,
    /// The edit notices read and not yet returned.
    pub(crate) edits: Vec<Notice>,
    /// The gestures the app has seen begin and not end.
    pub(crate) gestures: OpenGestures,
    /// Whether a values change was raised that the controller's values have not been followed for.
    pub(crate) is_value_sync_pending: bool,
    /// What [`try_next_report`](Controller::try_next_report) has gathered and waits for.
    pub(crate) reporting: Reporting,
}

impl Controller {
    #[expect(
        clippy::too_many_arguments,
        reason = "what an activation hands on, at its one call"
    )]
    pub(crate) fn new(
        binding: Box<dyn ControllerBinding>,
        activation: Activation,
        instance: InstanceId,
        identity: Rc<Identity>,
        sender: ParamSender,
        notices: PendingNotices,
        notices_lost: Losses,
        resize: ResizeAnswer,
        menus: Menus,
        queued: VecDeque<Report>,
    ) -> Controller {
        Controller {
            binding,
            resize,
            inner: Box::new(Inner {
                tail: Arc::new(AtomicU64::new(encode_tail(activation.tail()))),
                menus,
                reporting: Reporting::new(ValueProgress::new(identity.notify.clone()), queued),
                is_value_sync_pending: notices.values,
                activation,
                instance,
                identity,
                sender,
                heard: None,
                is_in_call: false,
                had_at_call: Vec::new(),
                is_loading: false,
                values_clamped: 0,
                notices_lost,
                is_flush_asked: notices.flush,
                notices,
                edits: Vec::new(),
                gestures: OpenGestures::default(),
            }),
        }
    }
}

impl Controller {
    /// Returns what the plugin reported when it was activated, such as its latency.
    ///
    /// This does not change while the plugin is active. If the plugin wants to change one of these
    /// values, [`take_notices`](Self::take_notices) returns a
    /// [`Notice::Restart`], and you get the new value from the next
    /// activation.
    #[must_use]
    pub fn activation(&self) -> &Activation {
        &self.inner.activation
    }

    /// Returns the plugin's tail now.
    ///
    /// [`activation`](Self::activation) has the tail it had when it was activated, which a plugin
    /// may change while it is active. [`take_notices`](Self::take_notices) then says so with
    /// [`Notice::TailChanged`], and still does after you read it here. No block has to run.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &mut tutti_plugin_host::Controller) {
    /// println!("rings on for {:?}", controller.tail());
    /// # }
    /// ```
    #[must_use]
    pub fn tail(&mut self) -> Tail {
        self.collect_notices();
        self.binding.tail()
    }

    /// Returns what loads this plugin again, the same as [`Plugin::source`](crate::Plugin::source).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &tutti_plugin_host::Controller) {
    /// println!("load it again with {:?}", controller.source());
    /// # }
    /// ```
    #[must_use]
    pub fn source(&self) -> &PluginSource {
        &self.inner.identity.source
    }

    /// Returns which plugin this is, the same as [`Plugin::plugin_id`](crate::Plugin::plugin_id).
    #[must_use]
    pub fn plugin_id(&self) -> PluginId {
        self.inner.identity.plugin_id.clone()
    }

    /// Returns the plugin's name, the same as [`Plugin::name`](crate::Plugin::name).
    #[must_use]
    pub fn name(&self) -> &str {
        self.binding.name()
    }

    /// Returns who made the plugin, the same as [`Plugin::vendor`](crate::Plugin::vendor).
    #[must_use]
    pub fn vendor(&self) -> Option<&str> {
        self.binding.vendor()
    }

    /// Returns the plugin's version, the same as [`Plugin::version`](crate::Plugin::version).
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.binding.version()
    }

    /// Returns the id of this instance, the same as [`Plugin::id`](crate::Plugin::id) before it was
    /// activated.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.inner.instance
    }

    /// Returns the underlying CLAP plugin, or `None` if this is not a CLAP plugin.
    ///
    /// Use it for features that only CLAP has.
    #[cfg(feature = "clap")]
    pub fn as_clap_mut(&mut self) -> Option<&mut tutti_clap::Plugin<tutti_clap::Active>> {
        self.binding.plugin().downcast_mut()
    }

    /// Returns the underlying VST 3 plugin, or `None` if this is not a VST 3 plugin.
    ///
    /// Use it for features that only VST 3 has.
    #[cfg(feature = "vst3")]
    pub fn as_vst3_mut(&mut self) -> Option<&mut tutti_vst3::Plugin<tutti_vst3::Active>> {
        self.binding.plugin().downcast_mut()
    }

    /// Returns the underlying Audio Unit, or `None` if this is not an Audio Unit.
    ///
    /// Use it for features that only Audio Units have.
    #[cfg(all(feature = "au", target_os = "macos"))]
    pub fn as_au_mut(&mut self) -> Option<&mut tutti_au::Plugin<tutti_au::Active>> {
        self.binding.plugin().downcast_mut()
    }
}

impl Controller {
    /// Whether `processor` is this activation's: the processor of another plugin is handed back.
    fn check_owns<F: Float>(&self, processor: &Processor<F>, call: &str) -> Result<(), Error> {
        if processor.instance() == self.inner.instance {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{call}: the processor belongs to another plugin"),
            ))
        }
    }

    /// Stops the plugin but keeps it loaded.
    ///
    /// You need this to change the sample rate, the block size or the ports: deactivate the plugin,
    /// then [activate](crate::Plugin::activate) it with a new [`Setup`](crate::Setup). It is also
    /// how you restart a plugin that asks for it, unless it asks to be
    /// [reloaded](crate::RestartReasons::RELOAD): then close it and load it again.
    ///
    /// This takes the processor back, so the plugin cannot be deactivated while your audio thread
    /// is still using it.
    ///
    /// The result holds the inactive plugin, and:
    ///
    /// - [`pending`](Deactivated::pending): parameter values you set, here or with
    ///   [`Processor::set_value`](crate::Processor::set_value), that the plugin did not get to see.
    ///   The plugin keeps them: its next activation gives them to it, and until then its
    ///   [`value`](crate::Plugin::value) answers them and a
    ///   [`save`](crate::Plugin::save) has them in [`State::pending`](crate::State::pending).
    /// - [`stop_error`](Deactivated::stop_error): the error of a VST 3 plugin that did not want to
    ///   stop. It is deactivated anyway.
    ///
    /// What the plugin told your app and you had not read stays with the plugin, see
    /// [`Plugin::try_next_report`](crate::Plugin::try_next_report).
    ///
    /// A CLAP plugin that asked for a flush while it was active is flushed here, also if you have
    /// run a block or a flush since: what your user changed in its window is among what it told.
    ///
    /// A VST 3 plugin that has values waiting is flushed here once, while it is still active, so
    /// that one that works out its latency or its ports as it is activated does so from them.
    /// `pending` then has only what that flush had no room for, or all of it if the plugin refused.
    /// What the plugin wrote in the flush, other than its parameters' values, is dropped.
    ///
    /// # Errors
    ///
    /// The error holds the controller and the processor, unchanged.
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the processor belongs to another plugin.
    /// - [`Busy`](crate::ErrorKind::Busy): another thread is using the plugin at this moment. This
    ///   can only happen if you also use the plugin through `as_clap_mut` or `as_vst3_mut`.
    ///
    /// # Examples
    ///
    /// Stop the plugin and save its state, which has the values it has not seen yet:
    ///
    /// ```
    /// use tutti_plugin_host::{Controller, Plugin, Processor, State, StatePurpose};
    ///
    /// fn deactivate_and_save(
    ///     controller: Controller,
    ///     processor: Processor<f32>,
    /// ) -> Result<(Plugin, State), Box<dyn std::error::Error>> {
    ///     let mut deactivated = controller.deactivate(processor)?;
    ///     let state = deactivated.plugin.save(StatePurpose::Project)?;
    ///     Ok((deactivated.plugin, state))
    /// }
    /// # let _ = deactivate_and_save;
    /// ```
    pub fn deactivate<F: Float>(
        mut self,
        mut old: Processor<F>,
    ) -> Result<Deactivated<Plugin>, Failed<(Controller, Processor<F>)>> {
        if let Err(error) = self.check_owns(&old, "deactivate") {
            return Err(Failed::new((self, old), error));
        }
        // What the plugin did to its values first, which may replace some of the processor's.
        self.sync_controller();
        // While the plugin is still active: one that computes its latency or its ports as it is
        // activated does so from the values it has then.
        old.flush_at_deactivation(self.binding.plugin());
        // Read before the processor is dropped: what was set on it is newer than what was set here.
        let untaken = old.untaken_values();
        match self.end(untaken) {
            Ok(deactivated) => {
                drop(old);
                Ok(deactivated)
            }
            Err(failed) => Err(failed.map(|controller| (controller, old))),
        }
    }

    /// Stops the plugin, closes it and frees its resources.
    ///
    /// This takes the processor back, so the plugin cannot be closed while your audio thread is
    /// still using it. It never waits.
    ///
    /// # Errors
    ///
    /// The error holds the controller and the processor, unchanged.
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the processor belongs to another plugin.
    /// - [`Busy`](crate::ErrorKind::Busy): another thread is using the plugin at this moment. Try
    ///   again later.
    pub fn close<F: Float>(
        self,
        old: Processor<F>,
    ) -> Result<Closed, Failed<(Controller, Processor<F>)>> {
        if let Err(error) = self.check_owns(&old, "close") {
            return Err(Failed::new((self, old), error));
        }
        match self.close_binding() {
            Ok(closed) => {
                drop(old);
                Ok(closed)
            }
            Err(failed) => Err(failed.map(|controller| (controller, old))),
        }
    }

    /// Deactivates the binding's plugin.
    fn end(
        mut self,
        untaken: Vec<(ParamId, Normalized)>,
    ) -> Result<Deactivated<Plugin>, Failed<Controller>> {
        self.sync_controller();
        if self.inner.notices.editor_closed {
            self.drop_answer_if_editor_closed();
        }
        let reading = self.unanswered_reading();
        let Controller {
            binding,
            resize,
            mut inner,
        } = self;
        match binding.deactivate() {
            Ok(mut deactivated) => {
                let mut pending: BTreeMap<_, _> = inner.sender.pending().collect();
                pending.extend(untaken);
                deactivated.pending = pending.into_iter().collect();
                // The next activation reads the tail.
                let notices_lost = inner.notices_lost + inner.notices.param_clears.losses();
                // An inactive plugin's flush is the layer's to run, not the app's to answer.
                // One it asked for, whether or not a take has told the app and whatever has run
                // since.
                let flush = inner.is_flush_asked;
                inner.notices.flush = false;
                let mut notices = inner.notices.notices(None);
                notices.extend(inner.edits);
                let queued = inner.reporting.into_due(notices, reading);
                let menus = inner.menus;
                let identity = inner.identity;
                let gestures = inner.gestures;
                let pending = deactivated.pending.clone();
                let mut deactivated = deactivated.map(|loaded| Plugin {
                    loaded,
                    instance: inner.instance,
                    identity,
                    carried: Box::new(Carried {
                        notices_lost,
                        queued,
                        pending,
                        raised: PendingNotices::default(),
                        gestures,
                    }),
                    resize,
                    menus,
                    edits: Box::default(),
                });
                if flush {
                    let mut raised = PendingNotices {
                        flush,
                        ..PendingNotices::default()
                    };
                    let mut edits = each_format!(&mut deactivated.plugin.loaded, Loaded(plugin) => {
                        FormatPlugin::finish_take(plugin, &mut raised)
                    });
                    deactivated
                        .plugin
                        .carried
                        .gestures
                        .follow(&mut edits.notices);
                    // As a take of the inactive plugin: a values change replaces what is pending.
                    if raised.values {
                        deactivated.plugin.carried.pending.clear();
                    }
                    deactivated.plugin.carried.raised.merge(raised);
                    deactivated.plugin.carried.drop_edited(&edits);
                    // The app's list too: setting these again is to do no harm.
                    deactivated
                        .pending
                        .clone_from(&deactivated.plugin.carried.pending);
                    let flushed = edits.notices.into_iter().map(Report::Notice);
                    deactivated.plugin.carried.queued.extend(flushed);
                }
                Ok(deactivated)
            }
            Err(failed) => Err(failed.map(|binding| Controller {
                binding,
                resize,
                inner,
            })),
        }
    }

    /// Closes the binding's plugin.
    fn close_binding(self) -> Result<Closed, Failed<Controller>> {
        let Controller {
            binding,
            resize,
            inner,
        } = self;
        binding.close().map_err(|failed| {
            failed.map(|binding| Controller {
                binding,
                resize,
                inner,
            })
        })
    }
}

impl Controller {
    /// Says that a value kept for the plugin while it was inactive was refused.
    pub(crate) fn refuse_kept(&mut self, id: ParamId) {
        self.inner.edits.push(Notice::SetRefused { id });
    }

    /// The table and the block count the processor shares with this controller.
    pub(crate) fn ordering(&self) -> (TurnTable, Arc<Blocks>, Arc<ValueProgress>, Arc<AtomicU64>) {
        (
            self.inner.sender.turn_table().clone(),
            self.inner.sender.blocks(),
            Arc::clone(&self.inner.reporting.progress),
            Arc::clone(&self.inner.tail),
        )
    }

    /// Takes `turn_table` as the table, which a plugin server shares with its client. Only before
    /// the first block, and with [`Processor::share`](crate::Processor::share).
    #[doc(hidden)]
    pub fn share(&mut self, turn_table: &TurnTable) {
        self.inner.sender.share(turn_table);
    }

    /// A plugin server has heard of the act of `turn` from its client: an edit of the plugin's
    /// read from now on was made after it, and before what the server has yet to hear of.
    #[doc(hidden)]
    pub fn heard(&mut self, turn: u64) {
        self.inner.heard = self.inner.heard.max(Some(turn));
    }
}

impl Controller {
    /// The gestures that an editor's end ended since the last call, by parameter and number, which
    /// a plugin server tells its client.
    #[doc(hidden)]
    pub fn take_ended_gestures(&mut self) -> Vec<(ParamId, u32)> {
        self.binding.take_ended_gestures()
    }

    /// A plugin server is about to call into the plugin for its client: what the plugin says
    /// from here until [`end_call`](Self::end_call) is ordered after what the server has heard
    /// and what the plugin had as the call began, and before what the client asked for since.
    #[doc(hidden)]
    pub fn begin_call(&mut self) {
        // What was said before the call is ordered as it is at any time.
        self.sync_controller();
        let turn_table = self.inner.sender.turn_table();
        let marks = (0..self.inner.sender.len()).map(|slot| turn_table.turn_of(slot));
        self.inner.had_at_call.clear();
        self.inner.had_at_call.extend(marks);
        self.inner.is_in_call = true;
    }

    #[doc(hidden)]
    pub fn end_call(&mut self) {
        self.sync_controller();
        self.inner.is_in_call = false;
    }

    /// What is read until [`end_load`](Self::end_load) was said while the plugin loaded what the
    /// act of `turn` asked for. Returns what is to be given back to it.
    pub(crate) fn begin_load(&mut self, turn: u64) -> (bool, Option<u64>) {
        let was_in_call = std::mem::replace(&mut self.inner.is_in_call, true);
        self.inner.is_loading = true;
        (was_in_call, self.inner.heard.replace(turn))
    }

    pub(crate) fn end_load(&mut self, turn: u64, (was_in_call, before): (bool, Option<u64>)) {
        self.inner.is_in_call = was_in_call;
        self.inner.is_loading = false;
        // A server has heard of the load, and what is edited from here on is newer than the values
        // it set.
        self.inner.heard = before.map(|before| before.max(turn.saturating_add(1)));
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("instance", &self.inner.instance)
            .field("activation", &self.inner.activation)
            .finish_non_exhaustive()
    }
}
