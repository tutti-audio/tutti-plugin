//! The slot's main thread: the life of its plugin.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use tutti_buffers::Float;
use tutti_plugin_db::PluginId;
use tutti_plugin_types::{
    Accepts, Activation, Deactivated, Error, ErrorKind, Layout, Notice, ParamId, ParamInfo,
    PresetLocation, Reply, Report, RestartReasons, Setup, State, TrackInfo, ValueMark,
};
use tutti_rt_notify::Listener;
use tutti_rt_notify::Notifiers;
use tutti_units::{Frame, Losses, Normalized};

use crate::calls::{
    Answer, Call, CallId, InstallError, OnDrop, Place, SaveError, Setting, SlotEvent, Status,
    next_number,
};
use crate::fade::Joint;
use crate::handover::{Handover, PlayingProcessor, ProcessorPlace};
use crate::knobs::{Knobs, Moment, SlotParams};
use crate::names::Names;
use crate::queue::EventQueue;
use crate::saved::{SavedParam, SavedSlot};
use crate::width::{Activated, Activating, AnyProcessor, Deactivating, Deactivation};
use crate::{Epoch, Instance, SlotProcessor};

/// What the app has set beside the knobs, for every instance. `None`: never set.
#[derive(Clone, Default)]
struct Settings {
    bypass: Option<bool>,
    track: Option<TrackInfo>,
}

/// What the next instance gets: `state`, then `over` it, then every knob newer than `at`.
struct KeptState {
    state: Option<State>,
    over: Vec<(ParamId, Normalized)>,
    at: Moment,
}

impl KeptState {
    fn new(mut state: Option<State>, params: &[SavedParam], at: Moment) -> KeptState {
        let mut over = state
            .as_mut()
            .map(|state| std::mem::take(&mut state.pending))
            .unwrap_or_default();
        over.extend(
            params
                .iter()
                .filter(|param| param.is_newer)
                .map(|param| (param.id, param.value)),
        );
        KeptState { state, over, at }
    }
}

/// A call that has no answer yet, and where it goes.
struct Unanswered {
    id: CallId,
    place: Place,
    /// Its failure comes with what the slot has.
    is_save: bool,
}

/// A call the instance has not answered. It answers in their order, so only the first is polled.
struct UnansweredCall {
    call: Option<CallId>,
    asked: Moment,
    reply: UnansweredReply,
}

enum UnansweredReply {
    /// The values it left are being read: its answer comes with them, so that the knobs are true.
    Reading(ValueMark, Result<Answer, Error>),
    Save(Reply<State>),
    Restore(Reply<Vec<(ParamId, Error)>>, State),
    Preset(Reply<()>),
    Setting(Reply<()>, Setting),
    /// The parameters are described anew, after the notice that says so, which is passed on
    /// once they are.
    Names(Reply<Vec<Result<ParamInfo, Error>>>, Notice),
}

/// An active instance's main-thread half.
struct Live<P: Instance> {
    control: P::Control,
    open: VecDeque<UnansweredCall>,
    /// The readings asked for and when.
    readings: VecDeque<(ValueMark, Moment)>,
    /// When the last one was asked.
    read: Moment,
    /// The last reading that came.
    read_to: Option<ValueMark>,
    /// Told before it played.
    early: VecDeque<Report>,
    /// A reading did not say what a knob is at, since a value of the app's was on its way.
    needs_reading: bool,
    /// The reading that was asked for this, until it or a later one has come.
    asked_again: Option<ValueMark>,
    /// The plugin asked for a restart that is not done yet, however often it asked.
    is_restart_kept: bool,
}

impl<P: Instance> Live<P> {
    fn new(control: P::Control, now: Moment, early: VecDeque<Report>) -> Live<P> {
        Live {
            control,
            open: VecDeque::new(),
            readings: VecDeque::new(),
            read: now,
            read_to: None,
            early,
            needs_reading: false,
            asked_again: None,
            is_restart_kept: false,
        }
    }

    /// `None` when the plugin cannot be asked, which it also says as it ends.
    fn read_values(&mut self, now: Moment) -> Option<ValueMark> {
        let mark = P::read_values(&mut self.control).ok()?;
        self.readings.push_back((mark, now));
        self.read = now;
        Some(mark)
    }

    /// When the reading `at` was asked for. The older ones do not come any more.
    fn asked(&mut self, at: ValueMark) -> Option<Moment> {
        while self.readings.front().is_some_and(|&(mark, _)| mark < at) {
            self.readings.pop_front();
        }
        self.readings
            .pop_front_if(|&mut (mark, _)| mark == at)
            .map(|(_, when)| when)
    }
}

/// A loaded plugin on its way in.
struct IncomingPlugin<P> {
    plugin: P,
    /// It is another plugin, which gets nothing of the last one, and this setup.
    replacement: Option<Setup>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "one per slot, and nearly always the large one"
)]
enum Life<P: Instance, F: Float> {
    /// No instance: none yet, none found, or it ended.
    Empty,
    Live(Live<P>),
    /// From one activation to the next, or to a state or a preset that waits for a block. The
    /// call is answered at the end.
    Moving {
        /// The instance that still plays.
        old: Option<Live<P>>,
        step: Step<P, F>,
        call: Option<CallId>,
    },
}

enum Step<P: Instance, F: Float> {
    /// The instance that plays answers what it was asked.
    Answering(AfterAnswer<P>),
    Saving {
        reply: Reply<State>,
        asked: Moment,
        new: IncomingPlugin<P>,
    },
    Restoring {
        reply: Reply<Vec<(ParamId, Error)>>,
        new: IncomingPlugin<P>,
    },
    Deactivating {
        reply: Deactivating<P, F>,
        setup: Option<Setup>,
    },
    Activating {
        reply: Activating<P, F>,
        from: From,
    },
    /// It is active and has its values, and is asked for what it has, which it answers once it has
    /// taken all of them. Then it goes into the place as soon as no block is in the way.
    Arriving {
        arrival: Arrival<P, F>,
        /// What it has, once it has said.
        values: Option<Vec<(ParamId, Normalized)>>,
    },
}

/// An instance that is about to play.
struct Arrival<P: Instance, F: Float> {
    live: Live<P>,
    processor: AnyProcessor<P, F>,
    /// When it was asked what it has, and the mark of that.
    asked: Moment,
    mark: ValueMark,
    from: From,
    /// [`PluginSlot::changes`] then.
    changes: u64,
    names: Box<ArrivingNames>,
}

/// What an arriving instance calls its parameters.
enum ArrivingNames {
    Asked(Reply<Vec<Result<ParamInfo, Error>>>),
    /// `None` where it did not say.
    Said(Option<Names>),
}

/// A call on the instance, made once nothing is in its way.
type Request<C> = Box<dyn FnOnce(&mut C, MutexGuard<'_, Knobs>) -> UnansweredReply + Send>;

enum AfterAnswer<P: Instance> {
    Install(IncomingPlugin<P>),
    Reactivate(Option<Setup>),
    Remove,
    /// A state or a preset, which waits for the block that has values of before it.
    Send {
        request: Request<P::Control>,
        since: Moment,
    },
}

enum From {
    /// A new instance: it gets `KeptState` over what it restored.
    New {
        id: PluginId,
        replacement: Option<Setup>,
    },
    /// The same one again, which has what it was not given before. A new setup that it refuses is
    /// dropped, and it is tried with the old one.
    Same {
        setup: Option<Setup>,
        refused: Option<Error>,
    },
}

/// What a look at an instance found.
#[derive(Default)]
struct InstanceNews {
    ended: Option<Error>,
    /// A reply was made that is still to be polled.
    has_asked: bool,
}

/// The least time from one restart to the next one that the plugin asks for.
const RESTART_SPACING: Duration = Duration::from_secs(1);

/// A [`load`](PluginSlot::load) that has no answer yet.
struct Load<P: Instance> {
    call: CallId,
    /// `None` once the plugin has come and is a move like an install.
    reply: Option<Reply<P::Loaded>>,
    /// The app dropped its call.
    is_dropped: Arc<AtomicBool>,
}

/// A place for a plugin, which stays while the plugin in it is loaded, replaced, restarted or
/// saved.
///
/// It is used on the main thread, and gives the audio thread a [`SlotProcessor`]. A call returns
/// at once: it is answered by [`wait`](Self::wait), or with a [`SlotEvent`]. The slot does its work
/// inside the calls you make, so keep taking its events. No call waits for the audio thread: a
/// move whose next step needs the plugin back from a block stays pending until a later call finds
/// the block gone.
///
/// A knob you turn reaches the plugin with the next block, or, while none runs, through the slot's
/// own calls. When you and the plugin, from its window for one, change a parameter at the same
/// moment, the plugin decides which stands, and the knob then shows that one. A plugin can go on
/// answering the value it had before a block for a moment after it. Where the slot was already
/// asking for values as your turn went to the plugin, it does not take that value from the answer
/// it asks for after the block: a plugin that chose exactly it, in the block that brought your turn
/// or before that answer, leaves the knob at yours. An answer to a reading first asked after the
/// block is followed as it is.
///
/// See the [crate's example](crate).
pub struct PluginSlot<P: Instance, F: Float = f32> {
    life: Life<P, F>,
    load: Option<Load<P>>,
    /// Why there is no instance, read only while the life is empty: [`Status::Empty`],
    /// [`Status::Failed`] or [`Status::Ended`].
    vacancy: Status,
    setup: Setup,
    settings: Settings,
    pub(crate) events: EventQueue,
    params: SlotParams,
    knobs: Arc<tutti_rt_lock::Mutex<Knobs>>,
    last: KeptState,
    /// Of the newest activation, or what `SavedSlot` says.
    activation: Option<Activation>,
    /// Of the newest activation.
    accepts: Option<Accepts>,
    /// As `accepts`, of the newest activation.
    is_converting: bool,
    pub(crate) slot: Arc<Handover<AnyProcessor<P, F>>>,
    /// A `wait` runs: a block that is in the way may be waited for.
    pub(crate) may_wait: bool,
    /// The processor of an instance that is gone is still in its place.
    has_dead_processor: bool,
    /// Tells this slot from every other.
    pub(crate) number: u64,
    /// The calls that have no answer yet, and where each one's goes.
    unanswered: Vec<Unanswered>,
    /// Which plugin the slot is for, once it had one.
    plugin: Option<PluginId>,
    /// Of the newest instance, or what `SavedSlot` says.
    names: Names,
    /// The parameter that bypasses the newest instance, if it has one.
    bypass_id: Option<ParamId>,
    node_epoch: Epoch,
    /// The saves not yet asked of an instance, as a move runs.
    saves: Vec<CallId>,
    /// Why an instance ended while another was on its way: the saves that wait fail with it if
    /// that one fails too.
    lost: Option<Error>,
    /// A notice that the parameters are described anew, told once they are.
    renamed: Option<Notice>,
    /// When the plugin in the slot last played again after a restart that it asked for.
    restarted_at: Option<Instant>,
    /// The parameters the app pushes by itself, kept over a change of knobs.
    driven: Vec<ParamId>,
    /// How often the app has changed a setting.
    changes: u64,
    processors: u64,
    /// Of the last `poll_next_event`. Whatever else takes the plugin forward keeps it.
    pub(crate) waker: Waker,
    pub(crate) listener: Listener,
}

impl<P: Instance, F: Float> fmt::Debug for PluginSlot<P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginSlot")
            .field("setup", &self.setup)
            .field("activation", &self.activation)
            .field("is_moving", &self.is_moving())
            .finish_non_exhaustive()
    }
}

impl<P: Instance, F: Float> Drop for PluginSlot<P, F> {
    fn drop(&mut self) {
        // The processors may outlive the slot: they are not to have the plugin then.
        if self.slot.flags.has_block_here() {
            // Waiting would never end. The processor goes with the last `SlotProcessor`, which
            // this thread has borrowed to its block.
            self.slot.is_there.store(false, Ordering::Relaxed);
            return;
        }
        let mut place = self.slot.lock();
        let old = self.slot.put(&mut place, None);
        drop(place);
        drop(old);
    }
}

fn busy() -> Error {
    Error::new(ErrorKind::Busy, "the plugin is being replaced")
}

/// A plugin that keeps none, as a CLAP plugin with no `clap.state`. `KeptState` stays, so every
/// knob ever set goes over nothing.
fn has_no_state(error: &Error) -> bool {
    error.kind() == ErrorKind::Unsupported
}

fn lock(knobs: &tutti_rt_lock::Mutex<Knobs>) -> MutexGuard<'_, Knobs> {
    knobs.lock()
}

impl<P: Instance, F: Float> PluginSlot<P, F> {
    /// An empty slot with what was saved, for the hosting's own constructors.
    pub(crate) fn with_saved(
        saved: SavedSlot,
        setup: Setup,
        notifiers: &Notifiers,
    ) -> PluginSlot<P, F> {
        let (notifier, listener) = notifiers.notifier();
        let values: Vec<_> = saved.params.iter().map(|p| (p.id, p.value)).collect();
        let (knobs, params) = Knobs::new(&values);
        let names = saved_names(&saved.params);
        let bypass_id = saved.bypass_param.filter(|&id| params.param(id).is_some());
        let settings = Settings {
            bypass: saved.bypass.filter(|_| bypass_id.is_none()),
            track: saved.track_name.map(|name| track_named(None, name)),
        };
        let last = KeptState::new(saved.state, &saved.params, knobs.now(false));
        PluginSlot {
            life: Life::Empty,
            load: None,
            vacancy: Status::Empty,
            setup,
            settings,
            events: EventQueue::default(),
            params,
            knobs: Arc::new(tutti_rt_lock::Mutex::new_initialized(knobs)),
            last,
            activation: saved.activation,
            accepts: None,
            is_converting: false,
            slot: Arc::new(Handover::new(notifier)),
            may_wait: false,
            has_dead_processor: false,
            number: next_number(),
            unanswered: Vec::new(),
            plugin: saved.plugin,
            names,
            bypass_id,
            node_epoch: Epoch(0),
            saves: Vec::new(),
            lost: None,
            renamed: None,
            restarted_at: None,
            driven: Vec::new(),
            changes: 0,
            processors: 0,
            waker: Waker::noop().clone(),
            listener,
        }
    }

    /// Puts another instance of the slot's own plugin in it, which gets the state and the knobs of
    /// the last one.
    ///
    /// Use it for the first plugin of a slot, and after one has ended. For another plugin, use
    /// [`replace`](Self::replace). The last instance plays until this one is ready, then this one
    /// takes over in one block, and stays if this one fails.
    ///
    /// The call fails, and the last instance plays on, when that one cannot be saved or this one
    /// refuses its state. [`remove`](Self::remove) the last one to give up on saving it: an
    /// `install` then takes nothing from it but what the slot has. For a state that is refused,
    /// also give the slot what [`to_saved`](Self::to_saved) answers with its `state` taken out to
    /// [`restore_under_knobs`](Self::restore_under_knobs): the instance then gets the knobs only.
    ///
    /// # Errors
    ///
    /// The instance back: while another move runs, and when it is of another plugin than the
    /// slot's.
    pub fn install(&mut self, instance: P) -> Result<Call<()>, InstallError<P>> {
        self.finish_move();
        if self.is_moving() {
            return Err(InstallError::Busy(instance));
        }
        if let Some(expected) = &self.plugin
            && *expected != instance.plugin_id()
        {
            return Err(InstallError::OtherPlugin {
                plugin: instance,
                expected: expected.clone(),
            });
        }
        Ok(self.move_to(IncomingPlugin {
            plugin: instance,
            replacement: None,
        }))
    }

    /// Puts another plugin in the slot, with the `setup` it and every later one gets.
    ///
    /// It gets nothing of the last one but the bypass and the track: its state and its knobs are
    /// its own. The last one plays until this one is ready, then this one takes over, and stays,
    /// with its setup and knobs, if this one fails.
    ///
    /// Make `setup`'s layout for the new plugin's ports: those of the last one may not fit it.
    ///
    /// # Errors
    ///
    /// The instance back, while another move runs.
    pub fn replace(&mut self, instance: P, setup: Setup) -> Result<Call<()>, InstallError<P>> {
        self.finish_move();
        if self.is_moving() {
            return Err(InstallError::Busy(instance));
        }
        Ok(self.move_to(IncomingPlugin {
            plugin: instance,
            replacement: Some(setup),
        }))
    }

    /// Takes the plugin that `loading` gives and installs it, as [`install`](Self::install)
    /// does once you have the plugin. The call is answered once it plays, or with why it does
    /// not.
    ///
    /// For a plugin in a server, `loading` is what `tutti_plugin_client::load` returns; in this
    /// process, what `tutti_plugin_host::Plugin::load` returns. A slot that has had no plugin
    /// yet, and was made with no save of one, activates it with the
    /// [default layout](tutti_plugin_types::Layout::default_for) for its ports, whatever layout
    /// the setup has.
    ///
    /// A plugin that plays goes on until the new one takes over. It goes on also if the load
    /// fails, and then only this call says so. [`status`](Self::status) is
    /// [`Loading`](Status::Loading) while none plays.
    ///
    /// Unlike other calls, **dropping this one stops the load**, at any point before the new
    /// plugin plays. Once it does, the load is done, and [`Started`](SlotEvent::Started) has
    /// said so. A slot with no plugin is then [`Empty`](Status::Empty), also if an earlier load
    /// had failed, or [`Ended`](Status::Ended) if its plugin had ended. The slot wakes whoever
    /// polls [`poll_next_event`](Self::poll_next_event), and does the rest in your next call.
    ///
    /// The call that finishes a replacement drops the old plugin. If it was the last one of its
    /// server, that closes the server and waits for its threads.
    ///
    /// A move that runs, such as a restart the plugin asked for, goes on, and the plugin that is
    /// loaded follows it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Busy`] while another load runs. `loading` is dropped then, which gives up on
    /// the plugin: unlike [`install`](Self::install), this call has nothing to give back.
    ///
    /// The call fails with what `loading` fails with, with
    /// [`ErrorKind::InvalidInput`] for another plugin than the slot's, and as that of
    /// [`install`](Self::install) does.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # #[cfg(feature = "server")]
    /// # mod with_a_server {
    /// use std::path::Path;
    ///
    /// use tutti_plugin_client::{Host, Plugin, Reports, Timeouts, load};
    /// use tutti_plugin_slot::PluginSlot;
    /// use tutti_plugin_slot::tutti_plugin_types::Error;
    ///
    /// fn open(slot: &mut PluginSlot<(Plugin, Reports)>, server: &Path) -> Result<(), Error> {
    ///     let host = Host::new("my app", "1.0");
    ///     let loading = load(server, "Synth.clap", &host, Timeouts::new());
    ///     let call = slot.load(loading)?;
    ///     slot.wait(call)
    /// }
    /// # }
    /// ```
    pub fn load(&mut self, loading: Reply<P::Loaded>) -> Result<Call<()>, Error> {
        self.finish_move();
        if self.load.is_some() {
            return Err(busy());
        }
        // Why an earlier load failed says nothing of this one, also if this one is dropped.
        if matches!(self.vacancy, Status::Failed(_)) {
            self.vacancy = Status::Empty;
        }
        let mut call = self.new_call(Answer::done);
        let is_dropped = Arc::new(AtomicBool::new(false));
        call.on_drop = Some(OnDrop {
            is_dropped: Arc::clone(&is_dropped),
            notifier: self.slot.notifier.clone(),
        });
        self.load = Some(Load {
            call: call.id,
            reply: Some(loading),
            is_dropped,
        });
        // So that the reply has a waker from here on.
        self.go_on();
        Ok(call)
    }

    /// Whether the plugin plays, loads, or why it does not play.
    ///
    /// It is what is in the slot now: the call takes the plugin forward first, and sees the server
    /// of a plugin that plays has ended also before its report comes. So after a block that
    /// played nothing because that server ended, it says [`Ended`](Status::Ended). While none
    /// plays and one is on its way, from a load, an install or a restart, the end of its server
    /// is seen when the move hears of it, and until then this is [`Loading`](Status::Loading).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_slot::{Instance, PluginSlot, Status};
    ///
    /// fn is_silent<P: Instance>(slot: &mut PluginSlot<P>) -> bool {
    ///     !matches!(slot.status(), Status::Playing)
    /// }
    /// ```
    pub fn status(&mut self) -> Status {
        let pushed = self.events.pushed();
        self.go_on();
        self.give_up_ended();
        // Whoever polls hears of it now: the report that would have woken it is not there yet.
        if self.events.pushed() > pushed {
            self.waker.wake_by_ref();
        }
        match &self.life {
            Life::Live(_) | Life::Moving { old: Some(_), .. } => Status::Playing,
            Life::Moving { old: None, .. } => Status::Loading,
            Life::Empty if self.load.is_some() => Status::Loading,
            Life::Empty => self.vacancy.clone(),
        }
    }

    /// Takes out an instance whose server has ended, ahead of its report.
    fn give_up_ended(&mut self) {
        match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Live(mut live) => {
                self.life = match P::server_exit(&live.control) {
                    Some(exit) => {
                        let open = std::mem::take(&mut live.open);
                        self.gone(open, None, ended_error(&exit))
                    }
                    None => Life::Live(live),
                };
            }
            Life::Moving {
                old: Some(live),
                step: Step::Answering(then),
                call,
            } => {
                self.life = match P::server_exit(&live.control) {
                    Some(exit) => {
                        let error = ended_error(&exit);
                        self.end_before_answer(live, then, call, error).0
                    }
                    None => Life::Moving {
                        old: Some(live),
                        step: Step::Answering(then),
                        call,
                    },
                };
            }
            Life::Moving {
                mut old,
                step,
                call,
            } => {
                let exit = old.as_ref().and_then(|old| P::server_exit(&old.control));
                if let Some(exit) = exit
                    && let Some(live) = old.take()
                {
                    self.gone_before_another(live.open, ended_error(&exit));
                }
                self.life = Life::Moving { old, step, call };
            }
            Life::Empty => {}
        }
    }

    /// Takes the load one step on. Returns whether the life may have another step now.
    fn go_on_loading(&mut self, cx: &mut Context<'_>) -> bool {
        let Some(load) = &mut self.load else {
            return false;
        };
        if load.is_dropped.load(Ordering::Acquire) {
            self.stop_loading();
            return true;
        }
        // Where a move runs, the plugin waits for its end, which has this called again.
        if matches!(self.life, Life::Moving { .. }) {
            return false;
        }
        let Some(reply) = &mut load.reply else {
            return false;
        };
        let Poll::Ready(loaded) = Pin::new(reply).poll_in(cx) else {
            return false;
        };
        load.reply = None;
        let id = load.call;
        match loaded.and_then(|loaded| self.take_loaded(loaded)) {
            Ok(plugin) => {
                let old = match std::mem::replace(&mut self.life, Life::Empty) {
                    Life::Live(live) => Some(live),
                    Life::Empty | Life::Moving { .. } => None,
                };
                let new = IncomingPlugin {
                    plugin,
                    replacement: None,
                };
                self.start(old, AfterAnswer::Install(new), id);
            }
            Err(error) => {
                if matches!(self.life, Life::Empty) {
                    self.vacancy = Status::Failed(error.clone());
                }
                self.answer(Some(id), Err(error));
            }
        }
        true
    }

    /// The load that waits for its plugin, and why this thread must not block for it, if it
    /// must not. It is to be asked right after [`advance`](Self::advance), which has looked.
    pub(crate) fn blocked_load(&self) -> Option<(CallId, Error)> {
        let load = self.load.as_ref()?;
        // A move is waited for first, and the reply is looked at after it.
        if matches!(self.life, Life::Moving { .. }) {
            return None;
        }
        Some((load.call, load.reply.as_ref()?.blocking_error()?))
    }

    /// The plugin of what was loaded, once it is the slot's and the setup fits it.
    fn take_loaded(&mut self, loaded: P::Loaded) -> Result<P, Error> {
        let (plugin, ports) = P::take_loaded(loaded);
        if let Some(expected) = &self.plugin
            && *expected != plugin.plugin_id()
        {
            let message = format!("load: the slot is for {expected:?}, another plugin");
            return Err(Error::new(ErrorKind::InvalidInput, message));
        }
        if self.activation.is_none() {
            self.setup.layout = Layout::default_for(&ports?);
        }
        Ok(plugin)
    }

    /// The app has dropped the call of the load. What plays goes on, and what is on its way is
    /// dropped.
    pub(crate) fn stop_loading(&mut self) {
        let Some(load) = self.load.take() else {
            return;
        };
        match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Moving {
                old,
                step,
                call: Some(call),
            } if call == load.call => {
                drop(step);
                match old {
                    Some(live) => self.life = Life::Live(live),
                    None => {
                        if let Some(lost) = self.lost.take() {
                            self.fail_saves(&lost);
                        }
                    }
                }
            }
            life => self.life = life,
        }
        self.unanswered.retain(|open| open.id != load.call);
    }

    /// Takes the plugin out of the slot without saving it. The knobs and the last saved state
    /// stay, and an [`install`](Self::install) of the same plugin goes on from them.
    ///
    /// Use it to unload the plugin. It is also the way out when the plugin cannot be saved any
    /// more, and an `install` therefore fails: remove it, then install. What it changed by itself
    /// since the last save is then lost, but for what the knobs have of it and you set.
    ///
    /// The plugin is gone once the call is answered, and blocks have had a fade to silence.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while a move runs, a load among them.
    pub fn remove(&mut self) -> Result<Call<()>, Error> {
        self.finish_move();
        if self.is_moving() {
            return Err(busy());
        }
        let call = self.new_call(Answer::done);
        self.vacancy = Status::Empty;
        match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Live(live) => self.start(Some(live), AfterAnswer::Remove, call.id),
            Life::Empty | Life::Moving { .. } => self.answer(Some(call.id), Ok(Answer::Done)),
        }
        Ok(call)
    }

    /// What the knob that bypasses the plugin of `control` says, where it has one. It goes with
    /// the slot to another plugin.
    fn bypass_knob(&self, control: &P::Control) -> Option<bool> {
        let knob = P::bypass_param(control).and_then(|id| self.params.param(id))?;
        Some(knob.load().get() >= 0.5)
    }

    /// The slot's own knob for the bypass, which it also has with no plugin.
    fn own_bypass(&self) -> Option<bool> {
        let knob = self.bypass_id.and_then(|id| self.params.param(id))?;
        Some(knob.load().get() >= 0.5)
    }

    /// Starts the move to `new`, with no move running.
    fn move_to(&mut self, new: IncomingPlugin<P>) -> Call<()> {
        let call = self.new_call(Answer::done);
        let old = match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Live(live) => Some(live),
            Life::Empty | Life::Moving { .. } => None,
        };
        self.start(old, AfterAnswer::Install(new), call.id);
        call
    }

    fn start(&mut self, old: Option<Live<P>>, then: AfterAnswer<P>, call: CallId) {
        self.life = Life::Moving {
            old,
            step: Step::Answering(then),
            call: Some(call),
        };
    }

    /// Activates the plugin again with `setup`, which every later one also gets. A setup that it
    /// refuses is dropped, and it plays on with the old one.
    ///
    /// Unlike [`install`](Self::install) and [`replace`](Self::replace), it has a gap: one instance
    /// cannot be activated twice, so the plugin is silent from when it is deactivated until it is
    /// active again.
    ///
    /// A CLAP plugin may keep its voices over this, so the first audio block after it resets the
    /// plugin and lifts the pedals, as one after a restart the plugin asked for does. An Audio
    /// Unit that runs in a process of its own can take longer than a block to be reset.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while another move runs.
    pub fn configure(&mut self, setup: Setup) -> Result<Call<()>, Error> {
        self.finish_move();
        if self.is_changing() {
            return Err(busy());
        }
        let call = self.new_call(Answer::done);
        match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Live(live) => {
                self.start(Some(live), AfterAnswer::Reactivate(Some(setup)), call.id)
            }
            Life::Empty | Life::Moving { .. } => {
                self.setup = setup;
                self.answer(Some(call.id), Ok(Answer::Done));
            }
        }
        Ok(call)
    }

    /// Saves the slot: the plugin's state, its knobs and its ports. During a move it is answered
    /// once the move is over, with what plays then. A load that waits for its plugin to come is
    /// no such move: the one that plays is asked at once. With no plugin, or one that keeps no state,
    /// it answers with what is known.
    ///
    /// # Errors
    ///
    /// The call is answered with a [`SaveError`], which has what is known, when the plugin ended,
    /// also in the move that the save waits for and with no other to take over, did not answer
    /// within its limit, or refused.
    pub fn save(&mut self) -> Call<SavedSlot, SaveError> {
        self.finish_move();
        let call = self.new_call(Answer::saved);
        if let Some(unanswered) = self.unanswered.last_mut() {
            unanswered.is_save = true;
        }
        self.saves.push(call.id);
        if !self.is_changing() {
            self.ask_saves();
        }
        call
    }

    /// Asks the plugin for the saves that wait, with no move running.
    fn ask_saves(&mut self) {
        for call in std::mem::take(&mut self.saves) {
            let Life::Live(live) = &mut self.life else {
                let saved = self.to_saved();
                self.answer(Some(call), Ok(Answer::Saved(Box::new(saved))));
                continue;
            };
            let mut knobs = lock(&self.knobs);
            Self::give_knobs(&mut knobs, &mut live.control, &mut self.events, &self.slot);
            let asked = knobs.now(self.slot.flags.is_value_on_way());
            drop(knobs);
            live.open.push_back(UnansweredCall {
                call: Some(call),
                asked,
                reply: UnansweredReply::Save(P::save(&mut live.control)),
            });
        }
    }

    /// What is known now, without asking the plugin and also during a move: its ports, its knobs,
    /// and the state of the last save or restore.
    #[must_use]
    pub fn to_saved(&self) -> SavedSlot {
        let mut knobs = lock(&self.knobs);
        let newer = knobs.newer(self.last.at);
        // The last one said: a knob, else what goes over the state. A knob has the latter only
        // once a reading has come.
        let said: HashMap<ParamId, Normalized> =
            self.last.over.iter().chain(&newer).copied().collect();
        let params = knobs
            .ids()
            .filter_map(|id| {
                let over = said.get(&id).copied();
                Some(SavedParam {
                    id,
                    name: self.names.name(id).unwrap_or_default().to_owned(),
                    value: over.or_else(|| knobs.value(id))?,
                    is_newer: over.is_some(),
                })
            })
            .collect();
        let bypass_param = self.bypass_id.filter(|&id| knobs.value(id).is_some());
        SavedSlot {
            plugin: self.plugin.clone(),
            state: self.last.state.clone(),
            params,
            activation: self.activation.clone(),
            bypass: self.settings.bypass.filter(|_| bypass_param.is_none()),
            bypass_param,
            track_name: self
                .settings
                .track
                .as_ref()
                .and_then(|track| track.name.clone()),
        }
    }

    /// Makes the slot what it was when `saved` was made of it. It answers with the values the
    /// plugin takes none of.
    ///
    /// With a plugin, the plugin gets the state of `saved`, over what it has, with the values
    /// turned after that state over it. Of a save with no state it gets every knob value the save
    /// names, and the knobs it doesn't name stay as the plugin has them. The knobs then show what
    /// the plugin reads. With none, the slot is what `from_saved` makes of
    /// `saved`: its state and its knobs and no others, for the next plugin.
    /// [`ParamsReplaced`](SlotEvent::ParamsReplaced) says that the handles of
    /// [`params`](Self::params) from before are not the slot's any more.
    ///
    /// It goes over every knob turned before it, and a knob turned after it goes over it. When a
    /// block has such an earlier value and has not played, the restore is a move until that block
    /// is gone, as [`load_preset`](Self::load_preset) is.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while a move runs, and
    /// [`InvalidInput`](ErrorKind::InvalidInput) for what was saved of another plugin.
    pub fn restore(&mut self, saved: &SavedSlot) -> Result<Call<Vec<(ParamId, Error)>>, Error> {
        self.finish_move();
        if self.is_changing() {
            return Err(busy());
        }
        self.check_plugin(saved, "restore: saved of another plugin")?;
        let call = self.new_call(Answer::restored);
        if matches!(self.life, Life::Empty) {
            self.become_saved(saved);
            self.take_settings(saved);
            self.answer(Some(call.id), Ok(Answer::Restored(Vec::new())));
            return Ok(call);
        }
        let now = self.moment(&lock(&self.knobs));
        let last = KeptState::new(saved.state.clone(), &saved.params, now);
        if let Some(mut state) = last.state {
            state.pending = last.over;
            let driven: HashSet<ParamId> = self.driven.iter().copied().collect();
            let loads: Vec<_> = saved
                .params
                .iter()
                .filter(|param| driven.contains(&param.id))
                .map(|param| (param.id, param.value))
                .collect();
            self.replace_values(&call, move |since| {
                Box::new(move |control, mut knobs| {
                    // No reading brings a driven knob what was saved.
                    for (id, value) in loads {
                        knobs.load(id, value, since);
                    }
                    UnansweredReply::Restore(P::restore(control, &state), state)
                })
            });
        } else {
            // No state holds any of them, so each enters as a knob does.
            let accepts = self.accepts.as_ref();
            for saved in &saved.params {
                // One that takes no value keeps its own.
                let takes = accepts.is_none_or(|accepts| accepts.check_change(saved.id).is_ok());
                if let Some(param) = self.params.param(saved.id).filter(|_| takes) {
                    param.store(saved.value);
                }
            }
            self.answer(Some(call.id), Ok(Answer::Restored(Vec::new())));
        }
        self.take_settings(saved);
        Ok(call)
    }

    /// The bypass and the track of `saved`. What it has none of stays as it was set.
    fn take_settings(&mut self, saved: &SavedSlot) {
        if let Some(is_bypassed) = saved.bypass {
            self.set_bypass(is_bypassed);
        }
        if let Some(name) = &saved.track_name {
            let track = track_named(self.settings.track.clone(), name.clone());
            self.set_track(&track);
        }
    }

    /// Makes a call that replaces the plugin's values, on the instance that plays. The turns
    /// before it are given first, and those after it go over what it loads. A block may have some
    /// of the first and not have sent them: the call then waits for that block, as a move does.
    fn replace_values<T>(
        &mut self,
        call: &Call<T>,
        request: impl FnOnce(Moment) -> Request<P::Control>,
    ) {
        let Life::Live(mut live) = std::mem::replace(&mut self.life, Life::Empty) else {
            return;
        };
        let knobs = Arc::clone(&self.knobs);
        let mut knobs = lock(&knobs);
        // Looked at once, before the knobs are given: a block can go meanwhile, and what it
        // drops is then neither given here nor to be turned again after the request.
        let is_value_on_way = self.slot.flags.is_value_on_way();
        Self::give_knobs(&mut knobs, &mut live.control, &mut self.events, &self.slot);
        if is_value_on_way {
            knobs.give_up_turns();
            let since = knobs.now(false);
            let then = AfterAnswer::Send {
                request: request(since),
                since,
            };
            self.start(Some(live), then, call.id);
        } else {
            let since = knobs.now(false);
            Self::send(&mut live, call.id, since, request(since), knobs);
            self.life = Life::Live(live);
        }
    }

    fn send(
        live: &mut Live<P>,
        call: CallId,
        asked: Moment,
        request: Request<P::Control>,
        knobs: MutexGuard<'_, Knobs>,
    ) {
        let reply = request(&mut live.control, knobs);
        live.open.push_back(UnansweredCall {
            call: Some(call),
            asked,
            reply,
        });
    }

    /// Gives a slot that has no instance the state and the values of `saved`, under every knob
    /// set since the slot was made (for one whose plugin has ended, since its last save or
    /// restore): the next instance gets them.
    ///
    /// For a copy whose knobs can be turned before the state is there: make it from
    /// [`to_saved`](Self::to_saved), and give it here what the original's [`save`](Self::save)
    /// answers.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](ErrorKind::InvalidInput) with an instance or for what was saved of
    /// another plugin, and [`Busy`](ErrorKind::Busy) while a move runs.
    pub fn restore_under_knobs(&mut self, saved: &SavedSlot) -> Result<(), Error> {
        self.finish_move();
        match self.life {
            Life::Empty => {}
            Life::Live(_) => {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "restore_under_knobs: a plugin is loaded",
                ));
            }
            Life::Moving { .. } => return Err(busy()),
        }
        self.check_plugin(saved, "restore_under_knobs: saved of another plugin")?;
        self.take_under(saved);
        // What was set on this slot goes over what is saved, as a knob turned does.
        match self.bypass_id.and_then(|id| self.params.param(id)) {
            Some(knob) => {
                if let Some(is_bypassed) = self.settings.bypass.take() {
                    knob.store(bypass_value(is_bypassed));
                }
            }
            None => self.settings.bypass = self.settings.bypass.or(saved.bypass),
        }
        if self.settings.track.is_none() {
            self.settings.track = saved.track_name.clone().map(|name| track_named(None, name));
        }
        Ok(())
    }

    fn check_plugin(&self, saved: &SavedSlot, what: &'static str) -> Result<(), Error> {
        match (&self.plugin, &saved.plugin) {
            (Some(ours), Some(theirs)) if ours != theirs => {
                Err(Error::new(ErrorKind::InvalidInput, what))
            }
            _ => Ok(()),
        }
    }

    /// Makes a slot with no instance what `from_saved` makes of `saved`.
    fn become_saved(&mut self, saved: &SavedSlot) {
        let values: Vec<_> = saved.params.iter().map(|p| (p.id, p.value)).collect();
        let knobs = Arc::clone(&self.knobs);
        let mut knobs = lock(&knobs);
        // Handles stay good where the knobs are the same ones in the same order.
        if knobs.ids().eq(values.iter().map(|&(id, _)| id)) {
            knobs.discard_writes();
            let at = knobs.now(false);
            for &(id, value) in &values {
                knobs.load(id, value, at);
            }
        } else {
            let (mut made, params) = Knobs::new(&values);
            made.set_driven(&self.driven);
            *knobs = made;
            self.params = params;
            self.replaced_params();
        }
        self.names = saved_names(&saved.params);
        self.last = KeptState::new(saved.state.clone(), &saved.params, knobs.now(false));
        drop(knobs);
        self.bypass_id = saved
            .bypass_param
            .filter(|&id| self.params.param(id).is_some());
        // A bypass asked for while it had no plugin is older than the knob that is restored.
        if self.bypass_id.is_some() {
            self.settings.bypass = None;
        }
        if self.plugin != saved.plugin {
            self.accepts = None;
            self.is_converting = false;
        }
        self.plugin.clone_from(&saved.plugin);
        let has_other_shape = match (&self.activation, &saved.activation) {
            (Some(old), Some(new)) => old.ports() != new.ports() || old.layout() != new.layout(),
            (old, new) => old.is_some() != new.is_some(),
        };
        let has_other_latency = match (&self.activation, &saved.activation) {
            (Some(old), Some(new)) => old.latency() != new.latency(),
            _ => false,
        };
        self.activation.clone_from(&saved.activation);
        if has_other_shape {
            self.change_shape();
        } else if has_other_latency {
            self.change_node();
        }
    }

    /// Takes what was saved into a slot with no instance, under what was set since the last state.
    fn take_under(&mut self, saved: &SavedSlot) {
        let knobs = Arc::clone(&self.knobs);
        let mut knobs = lock(&knobs);
        let set_since = knobs.newer(self.last.at);
        for param in &saved.params {
            if !param.name.is_empty() {
                self.names.add(param.id, param.name.clone());
            }
        }
        let mut values: Vec<_> = knobs
            .ids()
            .filter_map(|id| Some((id, knobs.value(id)?)))
            .collect();
        let had = values.len();
        values.extend(
            saved
                .params
                .iter()
                .filter(|param| knobs.value(param.id).is_none())
                .map(|param| (param.id, param.value)),
        );
        if values.len() > had {
            self.remake_knobs(&mut knobs, &values);
        }
        let at = knobs.now(false);
        let kept: HashSet<ParamId> = set_since.iter().map(|&(id, _)| id).collect();
        for param in &saved.params {
            if !kept.contains(&param.id) {
                knobs.load(param.id, param.value, at);
            }
        }
        self.last = KeptState::new(saved.state.clone(), &saved.params, knobs.now(false));
        self.last.over.extend(set_since);
        drop(knobs);
        self.bypass_id = self.bypass_id.or(saved
            .bypass_param
            .filter(|&id| self.params.param(id).is_some()));
        let has_other_shape = self.activation.is_none() && saved.activation.is_some();
        if has_other_shape {
            self.activation.clone_from(&saved.activation);
        }
        if saved.plugin.is_some() {
            self.plugin.clone_from(&saved.plugin);
        }
        if has_other_shape {
            self.change_shape();
        }
    }

    /// The values you push in every block, such as a knob with a signal added. Their cells stay
    /// what you set: they do not follow the plugin, and they go over its state in what is saved.
    /// Each call replaces the list, and [`replace`](Self::replace) empties it.
    pub fn set_driven(&mut self, params: &[ParamId]) {
        self.driven = params.to_vec();
        lock(&self.knobs).set_driven(params);
        self.slot.wake_blocks();
    }

    /// Has the plugin load a preset. The knobs follow it.
    ///
    /// # Errors
    ///
    /// [`Gone`](ErrorKind::Gone) with no plugin, [`Busy`](ErrorKind::Busy) while a move runs. It
    /// is itself a move when a block has a value turned before it, which it then waits for.
    pub fn load_preset(
        &mut self,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Result<Call<()>, Error> {
        self.finish_move();
        match self.life {
            Life::Empty => return Err(Error::new(ErrorKind::Gone, "no plugin is loaded")),
            Life::Moving { .. } => return Err(busy()),
            Life::Live(_) => {}
        }
        let call = self.new_call(Answer::done);
        let key = key.map(str::to_owned);
        self.replace_values(&call, move |_| {
            Box::new(move |control, _knobs| {
                UnansweredReply::Preset(P::load_preset(control, location, key.as_deref()))
            })
        });
        Ok(call)
    }

    /// Bypasses the plugin, or stops doing so. The slot keeps it, and tells this instance and
    /// every later one as soon as there is one. If one does not take it:
    /// [`SlotEvent::Refused`]. Where the plugin has a parameter for it, this turns that knob, and
    /// the knob is what is kept.
    pub fn set_bypass(&mut self, is_bypassed: bool) {
        self.settings.bypass = Some(is_bypassed);
        self.changes += 1;
        self.tell_live(Setting::Bypass);
    }

    /// Tells the plugin about the track it is on, and every later one.
    pub fn set_track(&mut self, track: &TrackInfo) {
        self.settings.track = Some(track.clone());
        self.changes += 1;
        self.tell_live(Setting::Track);
    }

    /// Tells the instance that plays, also one that another is on its way to take over from.
    fn tell_live(&mut self, setting: Setting) {
        let settings = match setting {
            Setting::Bypass => Settings {
                bypass: self.settings.bypass,
                track: None,
            },
            _ => Settings {
                bypass: None,
                track: self.settings.track.clone(),
            },
        };
        let mut life = std::mem::replace(&mut self.life, Life::Empty);
        match &mut life {
            Life::Live(live) => {
                if self.tell(live, &settings) {
                    // The knob is what is kept from here on.
                    self.settings.bypass = None;
                }
            }
            // The one on its way gets it too.
            Life::Moving {
                old: Some(live), ..
            } => {
                self.tell(live, &settings);
            }
            // With no instance, a knob the slot has for it is what is kept.
            Life::Moving { .. } | Life::Empty => {
                let knob = self.bypass_id.and_then(|id| self.params.param(id));
                if let (Some(knob), Some(is_bypassed)) = (knob, settings.bypass) {
                    knob.store(bypass_value(is_bypassed));
                    self.settings.bypass = None;
                }
            }
        }
        self.life = life;
        self.waker.wake_by_ref();
    }

    /// Tells the plugin of `live` the `settings` that are there. Returns whether the bypass went
    /// to a knob.
    fn tell(&mut self, live: &mut Live<P>, settings: &Settings) -> bool {
        let asked = self.moment(&lock(&self.knobs));
        let open = |reply| UnansweredCall {
            call: None,
            asked,
            reply,
        };
        let mut is_on_knob = false;
        if let Some(is_bypassed) = settings.bypass {
            let knob = P::bypass_param(&live.control).and_then(|id| self.params.param(id));
            if let Some(knob) = knob {
                knob.store(bypass_value(is_bypassed));
                is_on_knob = true;
            } else {
                let reply = P::set_bypass(&mut live.control, is_bypassed);
                live.open
                    .push_back(open(UnansweredReply::Setting(reply, Setting::Bypass)));
            }
        }
        if let Some(track) = &settings.track {
            let reply = P::set_track(&mut live.control, track);
            live.open
                .push_back(open(UnansweredReply::Setting(reply, Setting::Track)));
        }
        is_on_knob
    }

    /// The knobs.
    #[must_use]
    pub fn params(&self) -> &SlotParams {
        &self.params
    }

    /// What the plugin calls the parameter `id`: as the newest instance says, from the
    /// [`Started`](SlotEvent::Started) that tells of it on, or as what the slot was saved with
    /// says. A plugin that renames one says so with its notice, and the name is the new one by
    /// the time you have that.
    #[must_use]
    pub fn param_name(&self, id: ParamId) -> Option<&str> {
        self.names.name(id)
    }

    /// The parameter that the plugin calls `name`: the first in the plugin's order, where
    /// several have the name.
    #[must_use]
    pub fn param_named(&self, name: &str) -> Option<ParamId> {
        self.names.named(name)
    }

    /// Differs from what it was before if a node made then no longer fits: at
    /// [`NeedsNewProcessor`](SlotEvent::NeedsNewProcessor), at
    /// [`ParamsReplaced`](SlotEvent::ParamsReplaced), at a [`Started`](SlotEvent::Started) with
    /// another latency, and when [`accepts`](Self::accepts) is first known. It never returns to
    /// what it was. A node made from this slot keeps it, and is out of date once the two differ.
    #[must_use]
    pub fn node_epoch(&self) -> Epoch {
        self.node_epoch
    }

    fn change_node(&mut self) {
        self.node_epoch = Epoch(self.node_epoch.0 + 1);
    }

    fn replaced_params(&mut self) {
        self.change_node();
        self.events.push_back(SlotEvent::ParamsReplaced);
    }

    /// The ports, the layout and the latency of the newest activation, or those the
    /// slot was made from (`from_saved`, or `in_process_from_saved`).
    #[must_use]
    pub fn activation(&self) -> Option<&Activation> {
        self.activation.as_ref()
    }

    /// What the plugin of the newest activation takes of what is pushed to it, kept as
    /// [`activation`](Self::activation) is. A slot made from what was saved has none until a
    /// plugin is there.
    #[must_use]
    pub fn accepts(&self) -> Option<&Accepts> {
        self.accepts.as_ref()
    }

    /// [`SlotProcessor::events_dropped`], for the thread that has the slot.
    #[must_use]
    pub fn events_dropped(&self) -> Losses {
        Losses::refused(self.slot.unsent.dropped())
    }

    /// Whether the plugin of the newest activation plays the other sample type than the slot's,
    /// kept as [`activation`](Self::activation) is. A slot plays every plugin its hosting can
    /// load: one that does not take the slot's samples takes the other type, and each block is
    /// converted on the way in and on the way out, with buffers made at the activation. Only an
    /// `f64` slot loses anything by it, which rounds to `f32` what an `f32` plugin plays. A
    /// restart or another plugin can change it.
    #[must_use]
    pub fn is_converting(&self) -> bool {
        self.is_converting
    }

    /// The setup the plugin is activated with, or the next one will be.
    #[must_use]
    pub fn setup(&self) -> &Setup {
        &self.setup
    }

    /// The active plugin itself, for what the slot has no door for: its window, its texts. `None`
    /// with no plugin and during a move. While a load waits for its plugin to come, it is the one
    /// that plays, which that load is to replace.
    pub fn instance_mut(&mut self) -> Option<&mut P::Controller> {
        match &mut self.life {
            Life::Live(live) => Some(P::controller(&mut live.control)),
            _ => None,
        }
    }

    /// A processor for the audio thread. The newest that has begun a block plays, so a graph can
    /// be built again while the old one runs.
    #[must_use]
    pub fn processor(&mut self) -> SlotProcessor<P, F> {
        self.processors += 1;
        SlotProcessor::new(
            Arc::clone(&self.slot),
            Arc::clone(&self.knobs),
            self.processors,
            Joint::new(self.activation.as_ref().map(Activation::layout)),
            self.setup.capacity,
        )
    }

    /// Whether no instance is loaded and none is on its way: before the first
    /// [`install`](Self::install), and after one has ended or was [removed](Self::remove).
    /// [`status`](Self::status) also says why.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match &self.load {
            Some(load) if load.is_dropped.load(Ordering::Acquire) => match &self.life {
                Life::Empty => true,
                // Its own move, which the next call stops.
                Life::Moving {
                    old: None, call, ..
                } => *call == Some(load.call),
                Life::Live(_) | Life::Moving { .. } => false,
            },
            Some(_) => false,
            None => matches!(self.life, Life::Empty),
        }
    }

    /// Whether a move runs: a [`load`](Self::load), an install, a replace, a remove, a
    /// [`configure`](Self::configure), a restart that the plugin asked for, or a restore or a
    /// preset that waits for a block. The calls that would start another are then refused as
    /// [`Busy`](ErrorKind::Busy), but for one case: while a load waits for its plugin to come,
    /// the one that plays can still be configured, restored and given a preset. It says nothing
    /// of whether a plugin is loaded or the last move worked.
    #[must_use]
    pub fn is_moving(&self) -> bool {
        match &self.load {
            // Its own move, which the next call stops, is none.
            Some(load) if load.is_dropped.load(Ordering::Acquire) => {
                matches!(&self.life, Life::Moving { call, .. } if *call != Some(load.call))
            }
            Some(_) => true,
            None => self.is_changing(),
        }
    }

    /// Whether the life is between two states, where a load that waits for its plugin is not: the
    /// instance that plays can be saved, configured and restored meanwhile.
    fn is_changing(&self) -> bool {
        matches!(self.life, Life::Moving { .. })
    }

    /// Starts the restart that is kept for the spacing between restarts, if one is, and returns
    /// whether this call began a restart that is still on its way. Call it before an export, or
    /// anything else that must not begin with a plugin about to restart.
    ///
    /// A restart that the plugin asks for less than a second after one is done when the second is
    /// over: an export runs faster than real time, so it could fall anywhere in it. After `true`,
    /// [`is_moving`](Self::is_moving) is `true` until the plugin plays again: wait as for any move.
    /// `false` says that this call left none on its way: while the plugin moves already, also with
    /// a restart, it does nothing. One whose second was over can have been done within this call,
    /// so read the [events](Self::try_next_event) either way. The next restart
    /// is spaced from it as usual, so a plugin that asks with each activation has its next one
    /// kept again, and plays on as it is. Call this once, not until it returns `false`.
    ///
    /// It starts what the slot has heard of by now. A plugin in a server may still be sending
    /// what it asks for, and a CLAP plugin asks only once a block has given it a knob: after a knob
    /// turned right before an export, such a plugin asks in the export's first block.
    ///
    /// Returns `false` while the plugin moves, and where none plays: while the first one loads,
    /// after one failed or ended, and for an empty slot. A load that waits for its plugin is no
    /// move of the one that plays, whose kept restart this starts.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_slot::{Instance, PluginSlot};
    /// use tutti_plugin_slot::tutti_plugin_types::Error;
    ///
    /// fn before_an_export<P: Instance>(slot: &mut PluginSlot<P>) -> Result<(), Error> {
    ///     // A move that runs first: one that fails leaves the old plugin with its kept restart.
    ///     slot.wait_while_moving()?;
    ///     slot.start_kept_restart();
    ///     slot.wait_while_moving()
    /// }
    /// ```
    pub fn start_kept_restart(&mut self) -> bool {
        if self.is_changing() {
            return false;
        }
        let pushed = self.events.pushed();
        // What the plugin has asked for by now, which starts a restart that is due.
        self.go_on();
        if let Life::Live(live) = &self.life
            && live.is_restart_kept
            && let Life::Live(live) = std::mem::replace(&mut self.life, Life::Empty)
        {
            self.life = Life::Moving {
                old: Some(live),
                step: Step::Answering(AfterAnswer::Reactivate(None)),
                call: None,
            };
        }
        // The work of a move is done at the next poll, and what was said here is there to take.
        if self.is_changing() || self.events.pushed() > pushed {
            self.waker.wake_by_ref();
        }
        self.is_changing()
    }

    /// A move that could have ended does so before a call, so that only one that still runs
    /// refuses it. An instance that plays is not looked at: it could begin a restart of its own
    /// just now, and refuse the call that `wait_while_moving` was for.
    fn finish_move(&mut self) {
        if self.load.is_some() || self.is_changing() {
            self.go_on();
        }
    }

    /// A call that is not refused, which is to be answered.
    fn new_call<T, E>(&mut self, take: fn(Result<Answer, Error>) -> Result<T, E>) -> Call<T, E> {
        self.waker.wake_by_ref();
        let id = CallId(next_number());
        let place = Place::default();
        self.unanswered.push(Unanswered {
            id,
            place: Arc::clone(&place),
            is_save: false,
        });
        Call {
            id,
            slot: self.number,
            place,
            take,
            is_answered: false,
            on_drop: None,
        }
    }

    /// Takes the plugin forward, waking whoever polled last for what is left.
    pub(crate) fn go_on(&mut self) {
        let waker = self.waker.clone();
        self.advance(&mut Context::from_waker(&waker));
    }

    fn answer(&mut self, call: Option<CallId>, answer: Result<Answer, Error>) {
        let Some(call) = call else {
            return;
        };
        if self.load.as_ref().is_some_and(|load| load.call == call) {
            self.load = None;
        }
        if let Some(at) = self.unanswered.iter().position(|open| open.id == call) {
            let Unanswered { place, is_save, .. } = self.unanswered.swap_remove(at);
            let answer = match answer {
                Err(error) if is_save => {
                    let saved = self.to_saved();
                    Ok(Answer::NotSaved(Box::new(SaveError::new(error, saved))))
                }
                answer => answer,
            };
            *place.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
            self.events.push_back(SlotEvent::Answered { call });
        }
    }

    /// Gives the plugin every knob turned, from the control side. Under the knobs' lock, so that no
    /// block takes a value meanwhile, and not the knobs of the values a block has on its way:
    /// what is set here is then newer than all that was sent for its parameter.
    fn give_knobs(
        knobs: &mut Knobs,
        control: &mut P::Control,
        events: &mut EventQueue,
        slot: &Handover<AnyProcessor<P, F>>,
    ) {
        // Looked at first: who sees no value on its way also sees one that was dropped.
        let is_value_on_way = slot.flags.is_value_on_way();
        if slot.flags.take_value_dropped() {
            knobs.turn_unsent_again();
        }
        knobs.take_for_control(is_value_on_way, |id, value| {
            if let Err(error) = P::set(control, id, value) {
                events.push_back(SlotEvent::Refused(Setting::Param(id), error));
            }
        });
    }

    fn moment(&self, knobs: &Knobs) -> Moment {
        knobs.now(self.slot.flags.is_value_on_way())
    }

    /// The lock of the processor's place, for a step that needs it: `None` while a block is in
    /// the way and no `wait` runs. The block then wakes the slot as it goes.
    fn lock_place<'a>(
        &mut self,
        slot: &'a Handover<AnyProcessor<P, F>>,
    ) -> Option<MutexGuard<'a, ProcessorPlace<AnyProcessor<P, F>>>> {
        if self.may_wait {
            return Some(slot.lock());
        }
        slot.try_lock().or_else(|| {
            slot.flags.wait_for_block();
            slot.try_lock()
        })
    }

    /// Takes the processor of an instance that is gone out of its place, if no block is in the
    /// way. Blocks have had nothing of it since [`gone`](Self::gone).
    fn drop_dead_processor(&mut self) {
        if !self.has_dead_processor {
            return;
        }
        let slot = Arc::clone(&self.slot);
        if let Some(mut place) = self.lock_place(&slot) {
            let old = slot.put(&mut place, None);
            drop(place);
            drop(old);
            self.has_dead_processor = false;
        }
    }

    /// Every step the answers that are there allow. Everything goes through here, so one place
    /// moves the life.
    pub(crate) fn advance(&mut self, cx: &mut Context<'_>) {
        self.drop_dead_processor();
        loop {
            // Before a plugin that plays is looked at: it could ask for a restart again.
            if !self.is_changing() {
                self.ask_saves();
            }
            let (life, has_moved) = match std::mem::replace(&mut self.life, Life::Empty) {
                Life::Empty => (Life::Empty, false),
                Life::Live(live) => self.live(live, cx),
                Life::Moving { old, step, call } => self.step(old, step, call, cx),
            };
            self.life = life;
            // After the move: a load waits while one runs, and is looked at in the pass that
            // ends it, however it ends. So no pass returns with no move running and the load's
            // reply not polled, which is what `blocked_load` goes by.
            let has_loaded = self.go_on_loading(cx);
            if !has_moved && !has_loaded && (self.saves.is_empty() || self.is_changing()) {
                return;
            }
        }
    }

    fn live(&mut self, mut live: Live<P>, cx: &mut Context<'_>) -> (Life<P, F>, bool) {
        if self.params.has_writes() || self.slot.flags.has_value_dropped() {
            let mut knobs = lock(&self.knobs);
            Self::give_knobs(&mut knobs, &mut live.control, &mut self.events, &self.slot);
            drop(knobs);
            self.slot.wake_blocks();
        }
        if live.needs_reading {
            if self.slot.flags.is_value_on_way() {
                self.slot.flags.wait_for_block();
            }
            if !self.slot.flags.is_value_on_way() {
                live.needs_reading = false;
                let now = lock(&self.knobs).now(false);
                live.asked_again = live.read_values(now);
            }
        }
        let found = self.look(&mut live, cx);
        if let Some(error) = found.ended {
            return (self.gone(live.open, None, error), false);
        }
        if live.is_restart_kept && self.is_restart_due() {
            let life = Life::Moving {
                old: Some(live),
                step: Step::Answering(AfterAnswer::Reactivate(None)),
                call: None,
            };
            return (life, true);
        }
        (Life::Live(live), false)
    }

    /// Whether a restart that the plugin asked for is done now: the first at once, and one asked
    /// soon after a restart when [`RESTART_SPACING`] is over, so that a plugin that asks with each
    /// activation costs a gap now and then and not the thread. Until then the next block that ends
    /// has the slot looked at again.
    fn is_restart_due(&self) -> bool {
        let is_due = self
            .restarted_at
            .is_none_or(|at| at.elapsed() >= RESTART_SPACING);
        if !is_due {
            self.slot.flags.wait_for_block();
        }
        is_due
    }

    /// The answers first, then what it tells: an edit told before an answer may then count as
    /// newer, which costs nothing, since its value is what the plugin has.
    fn look(&mut self, live: &mut Live<P>, cx: &mut Context<'_>) -> InstanceNews {
        loop {
            self.answers(live, cx);
            let told = self.reports(live, cx);
            let found = InstanceNews {
                ended: told.ended,
                has_asked: told.has_asked,
            };
            let has_read = |open: &UnansweredCall| matches!(open.reply, UnansweredReply::Reading(mark, _) if live.read_to >= Some(mark));
            let has_more = found.has_asked || live.open.front().is_some_and(has_read);
            if found.ended.is_some() || !has_more {
                return found;
            }
        }
    }

    fn answers(&mut self, live: &mut Live<P>, cx: &mut Context<'_>) {
        while let Some(open) = live.open.front_mut() {
            // Whether the call replaced the plugin's values.
            let (answer, replaced) = match &mut open.reply {
                UnansweredReply::Reading(mark, answer) => {
                    if live.read_to < Some(*mark) {
                        break;
                    }
                    (std::mem::replace(answer, Ok(Answer::Done)), false)
                }
                UnansweredReply::Save(reply) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(Ok(state)) => {
                        self.last = KeptState::new(Some(state), &[], open.asked);
                        (Ok(Answer::Saved(Box::new(self.to_saved()))), false)
                    }
                    Poll::Ready(Err(error)) if has_no_state(&error) => {
                        (Ok(Answer::Saved(Box::new(self.to_saved()))), false)
                    }
                    Poll::Ready(Err(error)) => (Err(error), false),
                },
                UnansweredReply::Restore(reply, state) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(Ok(refused)) => {
                        self.last = KeptState::new(Some(state.clone()), &[], open.asked);
                        (Ok(Answer::Restored(refused)), true)
                    }
                    Poll::Ready(Err(error)) => (Err(error), true),
                },
                UnansweredReply::Preset(reply) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(answer) => (answer.map(|()| Answer::Done), true),
                },
                UnansweredReply::Names(reply, notice) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(answer) => {
                        if let Ok(params) = answer {
                            self.names = Names::of(params);
                        }
                        self.events.push_back(SlotEvent::Notice(notice.clone()));
                        (Ok(Answer::Done), false)
                    }
                },
                UnansweredReply::Setting(reply, setting) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(answer) => {
                        if let Err(error) = answer {
                            self.events.push_back(SlotEvent::Refused(*setting, error));
                        }
                        (Ok(Answer::Done), false)
                    }
                },
            };
            let Some(open) = live.open.pop_front() else {
                break;
            };
            if replaced {
                self.slot.values_answered();
                let now = self.moment(&lock(&self.knobs));
                // The state after a preset is not known, so it is asked for.
                if matches!(open.reply, UnansweredReply::Preset(_)) && answer.is_ok() {
                    let reply = UnansweredReply::Save(P::save(&mut live.control));
                    live.open.push_back(UnansweredCall {
                        call: None,
                        asked: now,
                        reply,
                    });
                }
                if let Some(mark) = live.read_values(now) {
                    live.open.push_front(UnansweredCall {
                        call: open.call,
                        asked: open.asked,
                        reply: UnansweredReply::Reading(mark, answer),
                    });
                    continue;
                }
            }
            self.answer(open.call, answer);
        }
    }

    fn reports(&mut self, live: &mut Live<P>, cx: &mut Context<'_>) -> InstanceNews {
        let mut found = InstanceNews::default();
        loop {
            let report = match live.early.pop_front() {
                Some(report) => report,
                None => match P::poll_report(&mut live.control, cx) {
                    Poll::Ready(report) => report,
                    Poll::Pending => return found,
                },
            };
            match report {
                Report::ValuesRead { at, values } => {
                    live.read_to = Some(at);
                    // One that failed leaves the knobs as they are.
                    if let Some(asked) = live.asked(at) {
                        let is_again = live.asked_again.is_some_and(|mark| at >= mark);
                        if is_again {
                            live.asked_again = None;
                        }
                        let mut knobs = lock(&self.knobs);
                        let is_on_way = self.slot.flags.is_value_on_way();
                        for (id, value) in values.into_iter().flatten() {
                            live.needs_reading |=
                                knobs.follow(id, value, asked, is_on_way, is_again);
                        }
                        drop(knobs);
                        self.events.push_back(SlotEvent::ValuesRead);
                    }
                }
                Report::Notice(notice) => {
                    let asks = self.told(notice, live.read);
                    // Kept with the instance that asked: one that plays on after a move that
                    // failed is still to be restarted.
                    live.is_restart_kept |= asks.restart;
                    if let Some(notice) = asks.renamed {
                        let asked = self.moment(&lock(&self.knobs));
                        live.open.push_back(UnansweredCall {
                            call: None,
                            asked,
                            reply: UnansweredReply::Names(P::params(&mut live.control), notice),
                        });
                        found.has_asked = true;
                    }
                    if asks.reading {
                        let now = self.moment(&lock(&self.knobs));
                        live.read_values(now);
                    }
                }
                // Something it said is gone, maybe a change of its values.
                Report::Lost(_) => {
                    let now = self.moment(&lock(&self.knobs));
                    live.read_values(now);
                }
                Report::Ended(exit) => {
                    found.ended = Some(ended_error(&exit));
                    return found;
                }
                // The slot sets nothing with a mark, and a report it does not know is not for it.
                _ => {}
            }
        }
    }

    /// What a notice asks of the slot. It is passed on to the app, but for a restart that the slot
    /// does itself.
    fn told(&mut self, notice: Notice, read: Moment) -> NoticeEffects {
        let mut asks = NoticeEffects::default();
        match &notice {
            Notice::Edit {
                id,
                kind: tutti_plugin_types::EditKind::Value(value),
            } => asks.reading = lock(&self.knobs).edit(*id, *value, read),
            // A changed range reads as another value.
            Notice::ParamsChanged { values, info } if *values || *info => asks.reading = true,
            Notice::Restart(reasons) => {
                // A plugin that gives no reason asks to be deactivated and activated all the same:
                // a CLAP plugin's `request_restart`, after which it may say a new latency from
                // inside `activate`.
                asks.restart = reasons.is_empty()
                    || reasons.intersects(RestartReasons::PORTS | RestartReasons::LATENCY);
                if !reasons.contains(RestartReasons::RELOAD) {
                    return asks;
                }
            }
            _ => {}
        }
        if let Notice::TailChanged(tail) = &notice {
            self.slot.set_tail(*tail);
        }
        // What a block is to answer, or to be told: a host that rests the slot hears of it.
        if matches!(
            notice,
            Notice::ProcessRequested | Notice::FlushRequested | Notice::TailChanged(_)
        ) {
            self.slot.wake_blocks();
        }
        match notice {
            Notice::ParamsChanged { info: true, .. } => asks.renamed = Some(notice),
            notice => self.events.push_back(SlotEvent::Notice(notice)),
        }
        asks
    }

    /// Answers the saves that wait for a move with `error`.
    fn fail_saves(&mut self, error: &Error) {
        for call in std::mem::take(&mut self.saves) {
            self.answer(Some(call), Err(error.clone()));
        }
    }

    /// As [`gone`](Self::gone), while another instance is on its way: it answers the saves that
    /// wait, if it gets there.
    fn gone_before_another(&mut self, open: VecDeque<UnansweredCall>, error: Error) {
        let saves = std::mem::take(&mut self.saves);
        self.gone(open, None, error.clone());
        self.saves = saves;
        self.lost = Some(error);
    }

    /// The one way an instance goes that no other takes the place of, whatever the reason:
    /// [`SlotEvent::Ended`] says it. The processor goes with it, and every call it had not
    /// answered fails.
    fn gone(
        &mut self,
        open: VecDeque<UnansweredCall>,
        call: Option<CallId>,
        error: Error,
    ) -> Life<P, F> {
        self.events.end_edits();
        self.slot.is_there.store(false, Ordering::Relaxed);
        self.has_dead_processor = true;
        self.drop_dead_processor();
        for open in open {
            // Done, and only its reading had not come: `last` has it, and the next instance gets
            // it.
            let answer = match open.reply {
                UnansweredReply::Reading(_, answer) => answer,
                _ => Err(error.clone()),
            };
            self.answer(open.call, answer);
        }
        self.answer(call, Err(error.clone()));
        // Those that wait for a move to end: what this instance had changed is lost to them.
        self.fail_saves(&error);
        // Of parameters that nobody will read again.
        self.renamed = None;
        self.vacancy = Status::Ended(error.clone());
        self.events.push_back(SlotEvent::Ended(error));
        Life::Empty
    }

    fn step(
        &mut self,
        mut old: Option<Live<P>>,
        step: Step<P, F>,
        call: Option<CallId>,
        cx: &mut Context<'_>,
    ) -> (Life<P, F>, bool) {
        if !matches!(step, Step::Answering(_)) {
            self.look_at_old(&mut old, cx);
        }
        match step {
            Step::Answering(then) => self.answering(old, then, call, cx),
            Step::Saving {
                mut reply,
                asked,
                new,
            } => {
                // What was edited since the save goes over it, and the old one's end does not end
                // the install.
                let error = match Pin::new(&mut reply).poll_in(cx) {
                    Poll::Pending if old.is_some() => {
                        let step = Step::Saving { reply, asked, new };
                        return (Life::Moving { old, step, call }, false);
                    }
                    Poll::Pending => None,
                    Poll::Ready(Ok(state)) => {
                        self.last = KeptState::new(Some(state), &[], asked);
                        None
                    }
                    Poll::Ready(Err(error)) if old.is_some() && has_no_state(&error) => None,
                    Poll::Ready(Err(error)) if old.is_some() && error.kind() != ErrorKind::Gone => {
                        return (self.failed(old, call, error), true);
                    }
                    Poll::Ready(Err(error)) => Some(error),
                };
                // The old one is not there to go on with. The call goes on with the new one.
                if let Some(error) = error
                    && let Some(live) = old.take()
                {
                    self.gone_before_another(live.open, error);
                }
                let step = self.restore_into(new);
                (Life::Moving { old, step, call }, true)
            }
            Step::Restoring { mut reply, new } => match Pin::new(&mut reply).poll_in(cx) {
                Poll::Pending => {
                    let step = Step::Restoring { reply, new };
                    (Life::Moving { old, step, call }, false)
                }
                // None is refused: `KeptState` took the state's pending values, which `confirm`
                // sets.
                Poll::Ready(Ok(_)) => {
                    let step = self.activate_new(new);
                    (Life::Moving { old, step, call }, true)
                }
                Poll::Ready(Err(error)) => (self.failed(old, call, error), true),
            },
            Step::Deactivating { mut reply, setup } => {
                match std::future::Future::poll(Pin::new(&mut reply), cx) {
                    Poll::Pending => {
                        let step = Step::Deactivating { reply, setup };
                        (Life::Moving { old, step, call }, false)
                    }
                    Poll::Ready(answer) => self.deactivated(answer, setup, call),
                }
            }
            Step::Activating { mut reply, from } => {
                match std::future::Future::poll(Pin::new(&mut reply), cx) {
                    Poll::Pending => {
                        let step = Step::Activating { reply, from };
                        (Life::Moving { old, step, call }, false)
                    }
                    Poll::Ready(answer) => self.activated(old, answer, from, call),
                }
            }
            Step::Arriving {
                mut arrival,
                values: None,
            } => loop {
                let control = &mut arrival.live.control;
                match P::poll_report(control, cx) {
                    Poll::Pending => {
                        let step = Step::Arriving {
                            arrival,
                            values: None,
                        };
                        return (Life::Moving { old, step, call }, false);
                    }
                    Poll::Ready(Report::ValuesRead { at, values }) if at >= arrival.mark => {
                        arrival.live.read_to = Some(at);
                        return match values {
                            Ok(values) => {
                                let step = Step::Arriving {
                                    arrival,
                                    values: Some(values),
                                };
                                (Life::Moving { old, step, call }, true)
                            }
                            Err(error) => (self.unready(old, arrival.from, call, error), true),
                        };
                    }
                    Poll::Ready(Report::ValuesRead { .. }) => {}
                    Poll::Ready(Report::Ended(exit)) => {
                        let error = ended_error(&exit);
                        return (self.unready(old, arrival.from, call, error), true);
                    }
                    Poll::Ready(report) => arrival.live.early.push_back(report),
                }
            },
            Step::Arriving {
                mut arrival,
                values: Some(values),
            } => {
                if let ArrivingNames::Asked(reply) = &mut *arrival.names {
                    let Poll::Ready(said) = Pin::new(reply).poll_in(cx) else {
                        return Self::still_arriving(old, arrival, values, call);
                    };
                    *arrival.names = ArrivingNames::Said(said.ok().map(Names::of));
                }
                self.arrive(old, arrival, values, call)
            }
        }
    }

    /// What the instance that still plays says, while another is on its way. One that has ended
    /// is taken out.
    fn look_at_old(&mut self, old: &mut Option<Live<P>>, cx: &mut Context<'_>) {
        let Some(live) = old else {
            return;
        };
        if let Some(error) = self.look(live, cx).ended
            && let Some(live) = old.take()
        {
            self.gone_before_another(live.open, error);
        }
    }

    /// The instance that was on its way failed: the old one plays on, or, where it was the same
    /// one again, it is gone.
    fn unready(
        &mut self,
        old: Option<Live<P>>,
        from: From,
        call: Option<CallId>,
        error: Error,
    ) -> Life<P, F> {
        match from {
            From::New { .. } => self.failed(old, call, error),
            From::Same { .. } => self.gone(VecDeque::new(), call, error),
        }
    }

    /// The instance that was to answer before a move is gone. An install goes on, as what the
    /// new one gets is known. Every other move is of this instance, and ends with it: no move is
    /// left that waits for one that is not there.
    fn end_before_answer(
        &mut self,
        mut live: Live<P>,
        then: AfterAnswer<P>,
        call: Option<CallId>,
        error: Error,
    ) -> (Life<P, F>, bool) {
        let open = std::mem::take(&mut live.open);
        match then {
            AfterAnswer::Install(..) => {
                self.gone_before_another(open, error);
                let step = Step::Answering(then);
                let old = None;
                (Life::Moving { old, step, call }, true)
            }
            _ => (self.gone(open, call, error), false),
        }
    }

    fn answering(
        &mut self,
        mut old: Option<Live<P>>,
        then: AfterAnswer<P>,
        call: Option<CallId>,
        cx: &mut Context<'_>,
    ) -> (Life<P, F>, bool) {
        let stay = |old, then| {
            let step = Step::Answering(then);
            (Life::Moving { old, step, call }, false)
        };
        if let Some(live) = &mut old {
            let found = self.look(live, cx);
            if let Some(error) = found.ended
                && let Some(live) = old.take()
            {
                return self.end_before_answer(live, then, call, error);
            }
        }
        let is_sending = matches!(then, AfterAnswer::Send { .. });
        let is_answered = old.as_ref().is_none_or(|live| live.open.is_empty());
        if !is_sending && !is_answered {
            return stay(old, then);
        }
        match then {
            AfterAnswer::Install(new) => {
                let step = self.leave(old.as_mut(), new);
                (Life::Moving { old, step, call }, true)
            }
            AfterAnswer::Reactivate(setup) => {
                let Some(mut live) = old else {
                    return (Life::Empty, false);
                };
                let Some(processor) = self.take_processor() else {
                    return stay(Some(live), AfterAnswer::Reactivate(setup));
                };
                Self::give_knobs(
                    &mut lock(&self.knobs),
                    &mut live.control,
                    &mut self.events,
                    &self.slot,
                );
                let reply = Deactivating::new(live.control, processor);
                let step = Step::Deactivating { reply, setup };
                (
                    Life::Moving {
                        old: None,
                        step,
                        call,
                    },
                    true,
                )
            }
            AfterAnswer::Remove => {
                let Some(live) = old else {
                    self.answer(call, Ok(Answer::Done));
                    return (Life::Empty, false);
                };
                let Some(processor) = self.take_processor() else {
                    return stay(Some(live), AfterAnswer::Remove);
                };
                // The processor before the instance it is of.
                drop(processor);
                drop(live);
                self.events.end_edits();
                self.vacancy = Status::Empty;
                self.answer(call, Ok(Answer::Done));
                (Life::Empty, false)
            }
            AfterAnswer::Send { request, since } => {
                let Some(mut live) = old else {
                    return (Life::Empty, false);
                };
                let slot = Arc::clone(&self.slot);
                let Some(place) = self.lock_place(&slot) else {
                    return stay(Some(live), AfterAnswer::Send { request, since });
                };
                // No block is there, and while the knobs are locked none takes a value.
                let knobs = Arc::clone(&self.knobs);
                let mut knobs = lock(&knobs);
                drop(place);
                // What blocks have taken since goes again, over what is loaded.
                knobs.turn_taken_again(since);
                let asked = knobs.now(false);
                if let Some(call) = call {
                    Self::send(&mut live, call, asked, request, knobs);
                }
                (Life::Live(live), true)
            }
        }
    }

    /// The processor out of its place, if no block is in the way.
    fn take_processor(&mut self) -> Option<AnyProcessor<P, F>> {
        let slot = Arc::clone(&self.slot);
        let mut place = self.lock_place(&slot)?;
        let taken = slot.put(&mut place, None);
        drop(place);
        Some(taken.expect("a live plugin has its processor").processor)
    }

    fn deactivated(
        &mut self,
        answer: Deactivation<P, F>,
        setup: Option<Setup>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        match answer {
            // The plugin keeps what is pending, and gives it to itself at its next activation.
            Ok(Deactivated { mut plugin, .. }) => {
                // What a plugin in this process had still to say. The next activation reads the
                // values, so an edit among them needs no reading of its own.
                let read = lock(&self.knobs).now(false);
                while let Some(report) = P::left_over(&mut plugin) {
                    // A reading of the old activation's is no answer to the next one's.
                    if let Report::Notice(notice) = report
                        && let Some(notice) = self.told(notice, read).renamed
                    {
                        // The next activation describes the parameters anew.
                        self.renamed = Some(notice);
                    }
                }
                let from = From::Same {
                    setup,
                    refused: None,
                };
                let step = self.activate(plugin, from);
                (
                    Life::Moving {
                        old: None,
                        step,
                        call,
                    },
                    true,
                )
            }
            Err(failed) => {
                let (both, error) = failed.into_parts();
                let now = lock(&self.knobs).now(false);
                let life = match both {
                    Some((control, processor)) => {
                        let live = Live::new(control, now, VecDeque::new());
                        self.resume(live, processor, call, error)
                    }
                    None => self.gone(VecDeque::new(), call, error),
                };
                (life, true)
            }
        }
    }

    fn activated(
        &mut self,
        old: Option<Live<P>>,
        answer: Activated<P, F>,
        from: From,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        let failed = match answer {
            Ok((control, processor)) => {
                return (self.confirm(old, control, processor, from, call), true);
            }
            Err(failed) => failed,
        };
        let (plugin, error) = failed.into_parts();
        match (from, plugin) {
            (From::Same { setup: Some(_), .. }, Some(plugin)) => {
                let from = From::Same {
                    setup: None,
                    refused: Some(error),
                };
                let step = self.activate(plugin, from);
                (Life::Moving { old, step, call }, true)
            }
            (from, _) => (self.unready(old, from, call, error), true),
        }
    }

    fn leave(&mut self, old: Option<&mut Live<P>>, new: IncomingPlugin<P>) -> Step<P, F> {
        match old {
            // Another plugin takes nothing of it, so nothing is saved.
            Some(old) if new.replacement.is_none() => {
                let mut knobs = lock(&self.knobs);
                Self::give_knobs(&mut knobs, &mut old.control, &mut self.events, &self.slot);
                let asked = self.moment(&knobs);
                drop(knobs);
                Step::Saving {
                    reply: P::save(&mut old.control),
                    asked,
                    new,
                }
            }
            _ => self.restore_into(new),
        }
    }

    fn restore_into(&mut self, mut new: IncomingPlugin<P>) -> Step<P, F> {
        match &self.last.state {
            // Another plugin does not get the last one's.
            Some(state) if new.replacement.is_none() => Step::Restoring {
                reply: new.plugin.restore_inactive(state),
                new,
            },
            _ => self.activate_new(new),
        }
    }

    fn activate_new(&self, new: IncomingPlugin<P>) -> Step<P, F> {
        let from = From::New {
            id: new.plugin.plugin_id(),
            replacement: new.replacement,
        };
        self.activate(new.plugin, from)
    }

    fn activate(&self, plugin: P, from: From) -> Step<P, F> {
        let setup = match &from {
            From::Same {
                setup: Some(setup), ..
            }
            | From::New {
                replacement: Some(setup),
                ..
            } => setup,
            _ => &self.setup,
        };
        Step::Activating {
            reply: Activating::new(plugin, setup.clone()),
            from,
        }
    }

    /// Activated: its values in their order, then its settings. Then it is asked for what it has,
    /// which it answers once it has taken all of them.
    ///
    /// The cells are not taken here: the instance that still plays may get them from its blocks.
    fn confirm(
        &mut self,
        old: Option<Live<P>>,
        mut control: P::Control,
        processor: AnyProcessor<P, F>,
        from: From,
        call: Option<CallId>,
    ) -> Life<P, F> {
        let mut knobs = lock(&self.knobs);
        let mut over = match &from {
            From::New {
                replacement: None, ..
            } => {
                let mut over = Vec::new();
                // With no state, the knobs are all there is of what the slot had.
                if self.last.state.is_none() {
                    let accepts = processor.accepts();
                    let settable = knobs.ids().filter(|&id| accepts.check_change(id).is_ok());
                    over.extend(settable.filter_map(|id| Some((id, knobs.value(id)?))));
                }
                over.extend(self.last.over.clone());
                over.extend(knobs.newer(self.last.at));
                over
            }
            // The knobs of another plugin's are not this one's.
            From::New { .. } | From::Same { .. } => Vec::new(),
        };
        let now = self.moment(&knobs);
        drop(knobs);
        // Where the bypass is a parameter, it goes as a value, and the reading brings the knob it.
        let bypass_param = P::bypass_param(&control);
        let carried = match &from {
            From::New {
                replacement: Some(_),
                ..
            } => old
                .as_ref()
                .map_or_else(|| self.own_bypass(), |old| self.bypass_knob(&old.control))
                .filter(|&is_bypassed| is_bypassed),
            _ => None,
        };
        let bypass = self.settings.bypass.or(carried);
        if let (Some(id), Some(is_bypassed)) = (bypass_param, bypass) {
            over.push((id, bypass_value(is_bypassed)));
        }
        for (id, value) in over {
            if let Err(error) = P::set(&mut control, id, value) {
                self.events
                    .push_back(SlotEvent::Refused(Setting::Param(id), error));
            }
        }
        let names = Box::new(ArrivingNames::Asked(P::params(&mut control)));
        let mut live = Live::new(control, now, VecDeque::new());
        let settings = Settings {
            bypass: bypass.filter(|_| bypass_param.is_none()),
            track: self.settings.track.clone(),
        };
        self.tell(&mut live, &settings);
        match live.read_values(now) {
            Some(mark) => {
                let arrival = Arrival {
                    live,
                    processor,
                    asked: now,
                    mark,
                    from,
                    changes: self.changes,
                    names,
                };
                let step = Step::Arriving {
                    arrival,
                    values: None,
                };
                Life::Moving { old, step, call }
            }
            None => {
                let error = Error::new(ErrorKind::Gone, "the plugin cannot be asked");
                self.unready(old, from, call, error)
            }
        }
    }

    /// A block has the processor's place: the next call that finds it gone tries again.
    fn still_arriving(
        old: Option<Live<P>>,
        arrival: Arrival<P, F>,
        values: Vec<(ParamId, Normalized)>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        let step = Step::Arriving {
            arrival,
            values: Some(values),
        };
        (Life::Moving { old, step, call }, false)
    }

    /// It takes over in one go, as soon as no block is in the way: the old one's blocks go on
    /// until then, and the first block after has the new one.
    fn arrive(
        &mut self,
        old: Option<Live<P>>,
        mut arrival: Arrival<P, F>,
        mut values: Vec<(ParamId, Normalized)>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        let slot = Arc::clone(&self.slot);
        // Knobs that are made now are in the plugin's order, as they are saved.
        if let ArrivingNames::Said(Some(names)) = &*arrival.names {
            names.sort(&mut values);
        }
        // Made before the lock: a block waits for nothing it does not have to.
        let mut made = matches!(
            arrival.from,
            From::New {
                replacement: Some(_),
                ..
            }
        )
        .then(|| Knobs::new(&values));
        // Only the swap needs the processor's place. The work on the knobs is done with them
        // locked and the place free: a block that begins meanwhile plays the old instance, and
        // takes no knob. No other caller of the two locks waits for one while it has the other.
        if self.lock_place(&slot).is_none() {
            return Self::still_arriving(old, arrival, values, call);
        }
        let knobs = Arc::clone(&self.knobs);
        let mut knobs = lock(&knobs);
        let mut forgotten = Vec::new();
        if made.is_none() {
            // Given to the old one, or turned while this one was asked.
            knobs.turn_again(arrival.asked);
            for &(id, value) in &values {
                arrival.live.needs_reading |= knobs.follow(id, value, arrival.asked, false, false);
            }
            self.make_knobs(&mut knobs, &values);
            // Not to be given a second time: a VST 3 plugin in a server takes a value given again
            // only when its controller has answered, and the first block would not have it.
            forgotten = knobs.forget_writes_of(&values);
        }
        let Some(mut place) = self.lock_place(&slot) else {
            // The old one plays on, and has not been given these.
            knobs.turn_again_at(&forgotten);
            drop(knobs);
            return Self::still_arriving(old, arrival, values, call);
        };
        let Arrival {
            mut live,
            processor,
            from,
            changes,
            names,
            ..
        } = arrival;
        let mut old = old;
        let is_closing_editor = matches!(from, From::New { .. })
            && old
                .as_mut()
                .is_some_and(|old| P::has_open_editor(&mut old.control));
        let mut answer = Ok(Answer::Done);
        let mut carried = None;
        let is_same = matches!(from, From::Same { .. });
        if !is_same {
            place.pedals.clear();
        }
        match &from {
            From::New { .. } => self.restarted_at = None,
            // A restart the plugin asked for, and not a move to another setup.
            From::Same {
                setup: None,
                refused: None,
            } => self.restarted_at = Some(Instant::now()),
            From::Same { .. } => {}
        }
        match from {
            From::New { id, replacement } => {
                // Of the instance before, and ahead of all that is said of this one.
                self.events.end_edits();
                self.plugin = Some(id);
                if let Some(setup) = replacement {
                    // Looked at again: it can have been turned since the new one was told.
                    if self.settings.bypass.is_none() {
                        carried = old.as_ref().map_or_else(
                            || self.own_bypass(),
                            |old| self.bypass_knob(&old.control),
                        );
                    }
                    self.setup = setup;
                }
            }
            From::Same { setup, refused, .. } => {
                if let Some(setup) = setup {
                    self.setup = setup;
                }
                if let Some(error) = refused {
                    answer = Err(error);
                }
            }
        }
        match *names {
            ArrivingNames::Said(Some(names)) => self.names = names,
            // Another plugin's are not this one's.
            _ if made.is_some() => self.names = Names::default(),
            _ => {}
        }
        self.bypass_id = P::bypass_param(&live.control);
        self.lost = None;
        let mut replaced = None;
        if let Some((made, params)) = made.take() {
            replaced = Some(std::mem::replace(&mut *knobs, made));
            self.params = params;
            self.driven.clear();
            self.last = KeptState::new(None, &[], knobs.now(false));
            self.replaced_params();
        }
        // Told once the locks are gone: telling takes the knobs' lock.
        let mut untold = None;
        if let Some(is_bypassed) = carried {
            match P::bypass_param(&live.control).and_then(|id| self.params.param(id)) {
                // A turn of the new one's knob, which the next block gives it.
                Some(knob) if (knob.load().get() >= 0.5) != is_bypassed => {
                    knob.store(bypass_value(is_bypassed));
                }
                Some(_) => {}
                None => {
                    self.settings.bypass = Some(is_bypassed);
                    untold = Some(Settings {
                        bypass: Some(is_bypassed),
                        track: None,
                    });
                }
            }
        }
        let activation = P::activation(&live.control).clone();
        let last = self.activation.as_ref();
        let has_other_shape = last.is_none_or(|old| {
            old.ports() != activation.ports() || old.layout() != activation.layout()
        });
        let latency = last
            .is_none_or(|old| old.latency() != activation.latency())
            .then(|| activation.latency());
        if has_other_shape {
            self.change_shape();
        }
        if latency.is_some() {
            self.change_node();
        }
        if self.accepts.is_none() {
            self.change_node();
        }
        self.accepts = Some(processor.accepts().clone());
        self.is_converting = processor.is_converting();
        slot.set_tail(activation.tail());
        let last_processor = slot.put(
            &mut place,
            Some(PlayingProcessor {
                processor,
                latency: activation.latency(),
                max_block: self.setup.max_block,
                steady_time: Frame::ZERO,
                needs_rest: is_same,
            }),
        );
        self.has_dead_processor = false;
        // The knobs first: the new instance's first block then has them.
        drop(knobs);
        drop(place);
        if let Some(settings) = untold {
            self.tell(&mut live, &settings);
        }
        // The processor before the instance it is of.
        drop(last_processor);
        drop(old);
        drop(replaced);
        if is_closing_editor {
            self.events
                .push_back(SlotEvent::Notice(Notice::EditorClosed));
        }
        if changes != self.changes {
            if self.tell(&mut live, &self.settings.clone()) {
                self.settings.bypass = None;
            }
        } else if P::bypass_param(&live.control).is_some() {
            // The knob is what is kept from here on.
            self.settings.bypass = None;
        }
        self.activation = Some(activation);
        if let Some(notice) = self.renamed.take() {
            self.events.push_back(SlotEvent::Notice(notice));
        }
        self.events.push_back(SlotEvent::ValuesRead);
        self.events.push_back(SlotEvent::Started { latency });
        self.answer(call, answer);
        (Life::Live(live), true)
    }

    fn change_shape(&mut self) {
        self.change_node();
        self.slot.shape.fetch_add(1, Ordering::Relaxed);
        self.events.push_back(SlotEvent::NeedsNewProcessor);
    }

    /// The instance on its way failed. The old one, if there is one, never stopped.
    fn failed(&mut self, old: Option<Live<P>>, call: Option<CallId>, error: Error) -> Life<P, F> {
        let Some(live) = old else {
            self.vacancy = Status::Failed(error.clone());
            self.answer(call, Err(error));
            if let Some(lost) = self.lost.take() {
                self.fail_saves(&lost);
            }
            return Life::Empty;
        };
        if call.is_none() {
            // A restart the plugin asked for has only this.
            self.events.push_back(SlotEvent::Failed(error.clone()));
        }
        self.answer(call, Err(error));
        Life::Live(live)
    }

    /// A deactivation that failed gave both halves back: they play on, reset, since Note Offs
    /// passed them by.
    fn resume(
        &mut self,
        mut live: Live<P>,
        processor: AnyProcessor<P, F>,
        call: Option<CallId>,
        error: Error,
    ) -> Life<P, F> {
        if self.tell(&mut live, &self.settings.clone()) {
            self.settings.bypass = None;
        }
        let latency = P::activation(&live.control).latency();
        // It was not deactivated: its setup is still the slot's.
        let max_block = self.setup.max_block;
        let slot = Arc::clone(&self.slot);
        // Nothing is in the place, so no block has the lock for longer than it takes to see it.
        let mut place = slot.lock();
        let last = slot.put(
            &mut place,
            Some(PlayingProcessor {
                processor,
                latency,
                max_block,
                steady_time: Frame::ZERO,
                needs_rest: true,
            }),
        );
        drop(place);
        drop(last);
        self.failed(Some(live), call, error)
    }

    /// The knobs are made here, once an install cannot fail any more, or from what was saved. A
    /// plugin with a parameter that has none gets new ones: with the values of the old knobs, and
    /// with what the plugin has where there was none. A parameter that cannot be read has no
    /// knob.
    fn make_knobs(&mut self, knobs: &mut Knobs, found: &[(ParamId, Normalized)]) {
        let ids: Vec<_> = found.iter().map(|&(id, _)| id).collect();
        if knobs.has_all(&ids) {
            return;
        }
        let values: Vec<_> = found
            .iter()
            .map(|&(id, read)| (id, knobs.value(id).unwrap_or(read)))
            .collect();
        self.remake_knobs(knobs, &values);
    }

    /// Puts knobs for `values` in place of `knobs`. What was set since the last state stays over
    /// it, and is turned again: the instance may not have it.
    fn remake_knobs(&mut self, knobs: &mut Knobs, values: &[(ParamId, Normalized)]) {
        let newer = knobs.newer(self.last.at);
        let (mut made, params) = Knobs::new(values);
        made.set_driven(&self.driven);
        *knobs = made;
        self.last.at = knobs.now(false);
        knobs.turn_again_all(&newer);
        self.last.over.extend(newer);
        self.params = params;
        self.replaced_params();
    }
}

/// The names that were saved. One that was saved with none has none.
fn saved_names(params: &[SavedParam]) -> Names {
    Names::new(
        params
            .iter()
            .filter(|param| !param.name.is_empty())
            .map(|param| (param.id, param.name.clone())),
    )
}

/// `track`, or a track nothing else is told of, called `name`.
fn track_named(track: Option<TrackInfo>, name: String) -> TrackInfo {
    let mut track = track.unwrap_or_default();
    track.name = Some(name);
    track
}

fn bypass_value(is_bypassed: bool) -> Normalized {
    if is_bypassed {
        Normalized::MAX
    } else {
        Normalized::MIN
    }
}

/// What a notice asks of the slot.
#[derive(Default)]
struct NoticeEffects {
    /// The notice, not yet passed on: the parameters are to be described anew first.
    renamed: Option<Notice>,
    restart: bool,
    /// The values have to be read.
    reading: bool,
}

fn ended_error(exit: &tutti_plugin_types::Exit) -> Error {
    let reason = match exit.cause() {
        tutti_plugin_types::ExitCause::Exited => "the plugin server exited",
        tutti_plugin_types::ExitCause::Killed => "the plugin server was killed",
        tutti_plugin_types::ExitCause::TimedOut => "the plugin server did not answer in time",
        _ => "the plugin server ended",
    };
    Error::new(ErrorKind::Gone, reason)
}

/// `Reply`'s future, by a name that its own `wait` methods do not take.
trait PollIn: std::future::Future + Unpin {
    fn poll_in(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        std::future::Future::poll(self, cx)
    }
}

impl<T> PollIn for Reply<T> {}

#[cfg(all(test, feature = "server"))]
mod tests {
    use tutti_buffers::MaxBlock;
    use tutti_plugin_client::{Plugin, Reports};
    use tutti_plugin_types::{Layout, hosting};
    use tutti_rt_notify::Notifiers;
    use tutti_units::{SampleRate, Samples};

    use super::*;

    #[test]
    fn a_dropped_load_leaves_no_call_behind() {
        let block = MaxBlock::new(Samples::new(64)).expect("a block");
        let setup = Setup::new(SampleRate::HZ_48000, block, Layout::default());
        let (notifiers, _tick) = Notifiers::new();
        let mut slot = PluginSlot::<(Plugin, Reports)>::new(setup, &notifiers);
        let (_answer, loading) = hosting::channel();
        let call = slot.load(loading).expect("asked");
        assert_eq!(slot.unanswered.len(), 1);
        drop(call);
        slot.go_on();
        assert!(slot.unanswered.is_empty() && slot.load.is_none());
    }
}
