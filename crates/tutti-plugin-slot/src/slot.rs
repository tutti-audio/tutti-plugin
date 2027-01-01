//! The slot's main thread: the life of its plugin.

use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use tutti_buffers::Float;
use tutti_plugin_db::PluginId;
use tutti_plugin_types::{
    Activation, Deactivated, Error, ErrorKind, Notice, ParamId, PresetLocation, Reply, Report,
    RestartReasons, Setup, State, TrackInfo, ValueMark,
};
use tutti_rt_notify::Listener;
use tutti_units::{Frame, Normalized};

use crate::calls::{Answer, Call, CallId, InstallError, Place, Setting, SlotEvent, next_number};
use crate::fade::Joint;
use crate::handover::{Handover, PlayingProcessor, ProcessorPlace};
use crate::hosting::{Activated, Deactivation};
use crate::knobs::{Knobs, Moment, SlotParams};
use crate::saved::{SavedParam, SavedSlot};
use crate::{Instance, SlotProcessor};

/// What the app has set beside the knobs, for every instance. `None`: never set.
#[derive(Clone, Default)]
struct Settings {
    bypass: Option<bool>,
    track: Option<TrackInfo>,
}

/// What the next instance gets: `state`, then `over` it, then every knob newer than `at`.
struct Last {
    state: Option<State>,
    over: Vec<(ParamId, Normalized)>,
    at: Moment,
}

impl Last {
    fn new(mut state: Option<State>, params: &[SavedParam], at: Moment) -> Last {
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
        Last { state, over, at }
    }
}

/// A call the instance has not answered. It answers in their order, so only the first is polled.
struct Open {
    call: Option<CallId>,
    asked: Moment,
    reply: OpenReply,
}

enum OpenReply {
    /// The values it left are being read: its answer comes with them, so that the knobs are true.
    Reading(ValueMark, Result<Answer, Error>),
    Save(Reply<State>),
    Restore(Reply<Vec<(ParamId, Error)>>, State),
    Preset(Reply<()>),
    Setting(Reply<()>, Setting),
}

/// An active instance's main-thread half.
struct Live<P: Instance> {
    control: P::Control,
    open: VecDeque<Open>,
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
struct New<P> {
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
    /// From one activation to the next. The call is answered at the end.
    Moving(Step<P, F>, Option<CallId>),
}

enum Step<P: Instance, F: Float> {
    /// The old instance answers what it was asked. In this step and in those of an instance on
    /// its way in, the old one still plays.
    Answering(Option<Live<P>>, Then<P>),
    Saving {
        reply: Reply<State>,
        asked: Moment,
        old: Option<Live<P>>,
        new: New<P>,
    },
    Restoring {
        reply: Reply<()>,
        old: Option<Live<P>>,
        new: New<P>,
    },
    Deactivating {
        reply: P::Deactivating<F>,
        setup: Option<Setup>,
    },
    Activating {
        reply: P::Activating<F>,
        from: From<P>,
    },
    /// It is active and has its values. It is asked for what it has, which it answers once it has
    /// taken all of them.
    Confirming {
        arrival: Arrival<P, F>,
        mark: ValueMark,
    },
    /// It has said it. It goes into the place as soon as no block is in the way.
    Arriving {
        arrival: Arrival<P, F>,
        values: Vec<(ParamId, Normalized)>,
    },
}

/// An instance that is about to play.
struct Arrival<P: Instance, F: Float> {
    live: Live<P>,
    processor: P::Processor<F>,
    /// When it was asked what it has.
    asked: Moment,
    from: From<P>,
    /// [`PluginSlot::changes`] then.
    changes: u64,
}

enum Then<P> {
    Install(New<P>),
    Reactivate(Option<Setup>),
}

enum From<P: Instance> {
    /// A new instance: it gets `Last` over what it restored.
    New {
        old: Option<Live<P>>,
        id: PluginId,
        replacement: Option<Setup>,
    },
    /// The same one again, with what it had not taken. A new setup that it refuses is dropped, and
    /// it is tried with the old one.
    Same {
        pending: Vec<(ParamId, Normalized)>,
        setup: Option<Setup>,
        refused: Option<Error>,
    },
}

/// What a look at an instance found.
#[derive(Default)]
struct Found {
    ended: Option<Error>,
    wants_restart: bool,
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
/// moment, the plugin decides which stands, and the knob then shows that one.
///
/// See the [crate's example](crate).
pub struct PluginSlot<P: Instance, F: Float = f32> {
    life: Life<P, F>,
    setup: Setup,
    settings: Settings,
    pub(crate) events: VecDeque<SlotEvent>,
    params: SlotParams,
    knobs: Arc<Mutex<Knobs>>,
    last: Last,
    /// Of the newest activation, or what `SavedSlot` says.
    activation: Option<Activation>,
    pub(crate) slot: Arc<Handover<P::Processor<F>>>,
    /// A `wait` runs: a block that is in the way may be waited for.
    pub(crate) may_wait: bool,
    /// A step stands until the block that has the processor is gone.
    pub(crate) is_blocked: bool,
    /// The processor of an instance that is gone is still in its place.
    has_dead_processor: bool,
    /// Tells this slot from every other.
    pub(crate) number: u64,
    /// The calls that have no answer yet, and where each one's goes.
    unanswered: Vec<(CallId, Place)>,
    /// Which plugin the slot is for, once it had one.
    plugin: Option<PluginId>,
    /// The parameters the app pushes by itself, kept over a change of knobs.
    driven: Vec<ParamId>,
    /// How often the app has changed a setting.
    changes: u64,
    processors: u64,
    /// Of the last `poll_next_event`. Whatever else takes the plugin forward keeps it.
    pub(crate) waker: Waker,
    pub(crate) listener: Option<Listener>,
}

impl<P: Instance, F: Float> fmt::Debug for PluginSlot<P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginSlot")
            .field("setup", &self.setup)
            .field("activation", &self.activation)
            .field("is_ready", &self.is_ready())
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

/// A plugin that keeps none, as a CLAP plugin with no `clap.state`. `Last` stays, so every knob
/// ever set goes over nothing.
fn has_no_state(error: &Error) -> bool {
    error.kind() == ErrorKind::Unsupported
}

fn lock(knobs: &Mutex<Knobs>) -> MutexGuard<'_, Knobs> {
    knobs.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<P: Instance, F: Float> PluginSlot<P, F> {
    /// An empty slot with what was saved, for the hosting's own constructors.
    pub(crate) fn with_saved(saved: SavedSlot, setup: Setup) -> PluginSlot<P, F> {
        let values: Vec<_> = saved.params.iter().map(|p| (p.id, p.value)).collect();
        let (knobs, params) = Knobs::new(&values);
        let last = Last::new(saved.state, &saved.params, knobs.now(false));
        PluginSlot {
            life: Life::Empty,
            setup,
            settings: Settings::default(),
            events: VecDeque::new(),
            params,
            knobs: Arc::new(Mutex::new(knobs)),
            last,
            activation: saved.activation,
            slot: Arc::new(Handover::new()),
            may_wait: false,
            is_blocked: false,
            has_dead_processor: false,
            number: next_number(),
            unanswered: Vec::new(),
            plugin: saved.plugin,
            driven: Vec::new(),
            changes: 0,
            processors: 0,
            waker: Waker::noop().clone(),
            listener: None,
        }
    }

    /// Puts another instance of the slot's own plugin in it, which gets the state and the knobs of
    /// the last one.
    ///
    /// Use it for the first plugin of a slot, and after one has ended. For another plugin, use
    /// [`replace`](Self::replace). The last instance plays until this one is ready, then this one
    /// takes over in one block, and stays if this one fails.
    ///
    /// # Errors
    ///
    /// The instance back: while another move runs, and when it is of another plugin than the
    /// slot's.
    pub fn install(&mut self, instance: P) -> Result<Call<()>, InstallError<P>> {
        self.finish_move();
        if !self.is_ready() {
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
        Ok(self.move_to(New {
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
    /// # Errors
    ///
    /// The instance back, while another move runs.
    pub fn replace(&mut self, instance: P, setup: Setup) -> Result<Call<()>, InstallError<P>> {
        self.finish_move();
        if !self.is_ready() {
            return Err(InstallError::Busy(instance));
        }
        Ok(self.move_to(New {
            plugin: instance,
            replacement: Some(setup),
        }))
    }

    /// What the knob that bypasses the plugin of `control` says, where it has one. It goes with
    /// the slot to another plugin.
    fn bypass_knob(&self, control: &P::Control) -> Option<bool> {
        let knob = P::bypass_param(control).and_then(|id| self.params.param(id))?;
        Some(knob.load().get() >= 0.5)
    }

    /// Starts the move to `new`, with no move running.
    fn move_to(&mut self, new: New<P>) -> Call<()> {
        let call = self.new_call(Answer::done);
        let old = match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Live(live) => Some(live),
            Life::Empty | Life::Moving(..) => None,
        };
        self.life = Life::Moving(Step::Answering(old, Then::Install(new)), Some(call.id));
        call
    }

    /// Activates the plugin again with `setup`, which every later one also gets. A setup that it
    /// refuses is dropped, and it plays on with the old one.
    ///
    /// Unlike [`install`](Self::install) and [`replace`](Self::replace), it has a gap: one instance
    /// cannot be activated twice, so the plugin is silent from when it is deactivated until it is
    /// active again.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while another move runs.
    pub fn configure(&mut self, setup: Setup) -> Result<Call<()>, Error> {
        self.finish_move();
        if !self.is_ready() {
            return Err(busy());
        }
        let call = self.new_call(Answer::done);
        match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Live(live) => {
                let then = Then::Reactivate(Some(setup));
                self.life = Life::Moving(Step::Answering(Some(live), then), Some(call.id));
            }
            Life::Empty | Life::Moving(..) => {
                self.setup = setup;
                self.answer(Some(call.id), Ok(Answer::Done));
            }
        }
        Ok(call)
    }

    /// Saves the slot: the plugin's state, its knobs and its ports. With no plugin it answers with
    /// what is known.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while a move runs.
    pub fn save(&mut self) -> Result<Call<SavedSlot>, Error> {
        self.finish_move();
        if !self.is_ready() {
            return Err(busy());
        }
        let call = self.new_call(Answer::saved);
        if matches!(self.life, Life::Empty) {
            let saved = self.to_saved();
            self.answer(Some(call.id), Ok(Answer::Saved(Box::new(saved))));
            return Ok(call);
        }
        self.ask(call.id, |control, knobs| {
            drop(knobs);
            OpenReply::Save(P::save(control))
        })?;
        Ok(call)
    }

    /// What is known now, without asking the plugin and also during a move: its ports, its knobs,
    /// and the state of the last save or restore.
    #[must_use]
    pub fn to_saved(&self) -> SavedSlot {
        let mut knobs = lock(&self.knobs);
        let newer = knobs.newer(self.last.at);
        // The last one said: a knob, else what goes over the state. A knob has the latter only
        // once a reading has come.
        let over = |id| {
            self.last
                .over
                .iter()
                .chain(&newer)
                .rfind(|&&(other, _)| other == id)
                .map(|&(_, value)| value)
        };
        let params = knobs
            .ids()
            .filter_map(|id| {
                let over = over(id);
                Some(SavedParam {
                    id,
                    value: over.or_else(|| knobs.value(id))?,
                    is_newer: over.is_some(),
                })
            })
            .collect();
        SavedSlot {
            plugin: self.plugin.clone(),
            state: self.last.state.clone(),
            params,
            activation: self.activation.clone(),
        }
    }

    /// Gives the plugin the state and the knobs of `saved`, over what it has. With no plugin, the
    /// next one gets them, and the slot gets the knobs of `saved` that it had none for. It
    /// answers with the values the plugin takes none of.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while a move runs, and
    /// [`InvalidInput`](ErrorKind::InvalidInput) for what was saved of another plugin.
    pub fn restore(&mut self, saved: &SavedSlot) -> Result<Call<Vec<(ParamId, Error)>>, Error> {
        self.finish_move();
        if !self.is_ready() {
            return Err(busy());
        }
        self.check_plugin(saved, "restore: saved of another plugin")?;
        let call = self.new_call(Answer::restored);
        if matches!(self.life, Life::Empty) {
            self.take_saved(saved, false);
            self.answer(Some(call.id), Ok(Answer::Restored(Vec::new())));
            return Ok(call);
        }
        let now = self.moment(&lock(&self.knobs));
        let last = Last::new(saved.state.clone(), &saved.params, now);
        if let Some(mut state) = last.state {
            state.pending = last.over;
            let driven = self.driven.clone();
            self.ask(call.id, |control, mut knobs| {
                // No reading brings a driven knob what was saved. After what was turned has been
                // given, which the state replaces.
                let now = knobs.now(false);
                for param in &saved.params {
                    if driven.contains(&param.id) {
                        knobs.load(param.id, param.value, now);
                    }
                }
                OpenReply::Restore(P::restore(control, &state), state)
            })?;
        } else {
            // Saved before the plugin had a state: only knobs, which enter as knobs do.
            for (id, value) in last.over {
                if let Some(param) = self.params.param(id) {
                    param.store(value);
                }
            }
            self.answer(Some(call.id), Ok(Answer::Restored(Vec::new())));
        }
        Ok(call)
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
            Life::Moving(..) => return Err(busy()),
        }
        self.check_plugin(saved, "restore_under_knobs: saved of another plugin")?;
        self.take_saved(saved, true);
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

    /// Takes what was saved into a slot with no instance: over the knobs, or under what was set
    /// since the last state.
    fn take_saved(&mut self, saved: &SavedSlot, is_under: bool) {
        let knobs = Arc::clone(&self.knobs);
        let mut knobs = lock(&knobs);
        let set_since = if is_under {
            knobs.newer(self.last.at)
        } else {
            knobs.discard_writes();
            Vec::new()
        };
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
        for param in &saved.params {
            if !set_since.iter().any(|&(id, _)| id == param.id) {
                knobs.load(param.id, param.value, at);
            }
        }
        self.last = Last::new(saved.state.clone(), &saved.params, knobs.now(false));
        self.last.over.extend(set_since);
        drop(knobs);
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
    /// [`Gone`](ErrorKind::Gone) with no plugin, [`Busy`](ErrorKind::Busy) while a move runs.
    pub fn load_preset(
        &mut self,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Result<Call<()>, Error> {
        self.finish_move();
        match self.life {
            Life::Empty => return Err(Error::new(ErrorKind::Gone, "no plugin is loaded")),
            Life::Moving(..) => return Err(busy()),
            Life::Live(_) => {}
        }
        let call = self.new_call(Answer::done);
        self.ask(call.id, |control, _knobs| {
            OpenReply::Preset(P::load_preset(control, location, key))
        })?;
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
        let mut life = std::mem::replace(&mut self.life, Life::Empty);
        match &mut life {
            Life::Live(live) => self.tell(live, Some(setting)),
            Life::Moving(step, _) => {
                if let Some(live) = step.playing_instance() {
                    // The one on its way gets it too.
                    let bypass = self.settings.bypass;
                    self.tell(live, Some(setting));
                    self.settings.bypass = bypass;
                }
            }
            Life::Empty => {}
        }
        self.life = life;
        self.waker.wake_by_ref();
    }

    fn tell(&mut self, live: &mut Live<P>, only: Option<Setting>) {
        let asked = self.moment(&lock(&self.knobs));
        let is_told = |setting| only.is_none_or(|only| only == setting);
        if is_told(Setting::Bypass)
            && let Some(is_bypassed) = self.settings.bypass
        {
            let knob = P::bypass_param(&live.control).and_then(|id| self.params.param(id));
            if let Some(knob) = knob {
                knob.store(bypass_value(is_bypassed));
                // The knob is what is kept from here on.
                self.settings.bypass = None;
            } else {
                let reply = OpenReply::Setting(
                    P::set_bypass(&mut live.control, is_bypassed),
                    Setting::Bypass,
                );
                live.open.push_back(Open {
                    call: None,
                    asked,
                    reply,
                });
            }
        }
        if is_told(Setting::Track)
            && let Some(track) = &self.settings.track
        {
            let reply = OpenReply::Setting(P::set_track(&mut live.control, track), Setting::Track);
            live.open.push_back(Open {
                call: None,
                asked,
                reply,
            });
        }
    }

    /// The knobs.
    #[must_use]
    pub fn params(&self) -> &SlotParams {
        &self.params
    }

    /// The ports, the layout and the latency of the newest activation, or those the
    /// slot was made from (`from_saved`, or `in_process_from_saved`).
    #[must_use]
    pub fn activation(&self) -> Option<&Activation> {
        self.activation.as_ref()
    }

    /// The active plugin itself, for what the slot has no door for: its window, its texts. `None`
    /// with no plugin and during a move.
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
        )
    }

    /// Whether no instance is loaded and none is on its way: before the first
    /// [`install`](Self::install), and after one has ended.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self.life, Life::Empty)
    }

    /// Whether no move runs, an install, a [`configure`](Self::configure) or a restart that the
    /// plugin asked for, so the next call is not refused as [`Busy`](ErrorKind::Busy). It does not
    /// say that a plugin is loaded.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        !matches!(self.life, Life::Moving(..))
    }

    /// A move that could have ended does so before a call, so that only one that still runs
    /// refuses it. An instance that plays is not looked at: it could begin a restart of its own
    /// just now, and refuse the call that `wait_until_ready` was for.
    fn finish_move(&mut self) {
        if !self.is_ready() {
            self.go_on();
        }
    }

    /// A call that is not refused, which is to be answered.
    fn new_call<T>(&mut self, take: fn(Answer) -> Option<T>) -> Call<T> {
        self.waker.wake_by_ref();
        let id = CallId(next_number());
        let place = Place::default();
        self.unanswered.push((id, Arc::clone(&place)));
        Call {
            id,
            slot: self.number,
            place,
            take,
            is_answered: false,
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
        if let Some(at) = self.unanswered.iter().position(|&(id, _)| id == call) {
            let (_, place) = self.unanswered.swap_remove(at);
            *place.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
            self.events.push_back(SlotEvent::Answered { call });
        }
    }

    /// The one way a call reaches the instance: the knobs first. A restore and a preset replace
    /// the values, so `ask` has the knobs locked until it returns: a knob turned meanwhile waits
    /// in its cell and goes over them.
    fn ask(
        &mut self,
        call: CallId,
        ask: impl FnOnce(&mut P::Control, MutexGuard<'_, Knobs>) -> OpenReply,
    ) -> Result<(), Error> {
        let Life::Live(live) = &mut self.life else {
            return Err(busy());
        };
        let mut knobs = lock(&self.knobs);
        Self::give_knobs(&mut knobs, &mut live.control, &mut self.events, &self.slot);
        let asked = knobs.now(self.slot.flags.is_value_on_way());
        let reply = ask(&mut live.control, knobs);
        live.open.push_back(Open {
            call: Some(call),
            asked,
            reply,
        });
        Ok(())
    }

    /// Gives the plugin every knob turned, from the control side. Under the knobs' lock, so that no
    /// block takes a value meanwhile, and not the knobs of the values a block has on its way:
    /// what is set here is then newer than all that was sent for its parameter.
    fn give_knobs(
        knobs: &mut Knobs,
        control: &mut P::Control,
        events: &mut VecDeque<SlotEvent>,
        slot: &Handover<P::Processor<F>>,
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
        slot: &'a Handover<P::Processor<F>>,
    ) -> Option<MutexGuard<'a, ProcessorPlace<P::Processor<F>>>> {
        if self.may_wait {
            return Some(slot.lock());
        }
        let place = slot.try_lock().or_else(|| {
            slot.flags.wait_for_block();
            slot.try_lock()
        });
        self.is_blocked |= place.is_none();
        place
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
        self.is_blocked = false;
        self.drop_dead_processor();
        loop {
            let (life, has_moved) = match std::mem::replace(&mut self.life, Life::Empty) {
                Life::Empty => (Life::Empty, false),
                Life::Live(live) => self.live(live, cx),
                Life::Moving(step, call) => self.step(step, call, cx),
            };
            self.life = life;
            if !has_moved {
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
                live.read_values(now);
            }
        }
        let found = self.look(&mut live, cx);
        if let Some(error) = found.ended {
            return (self.gone(live.open, None, error), false);
        }
        if found.wants_restart {
            let step = Step::Answering(Some(live), Then::Reactivate(None));
            return (Life::Moving(step, None), true);
        }
        (Life::Live(live), false)
    }

    /// The answers first, then what it tells: an edit told before an answer may then count as
    /// newer, which costs nothing, since its value is what the plugin has.
    fn look(&mut self, live: &mut Live<P>, cx: &mut Context<'_>) -> Found {
        let mut found = Found::default();
        loop {
            self.answers(live, cx);
            let told = self.reports(live, cx);
            found = Found {
                ended: told.ended,
                wants_restart: found.wants_restart || told.wants_restart,
            };
            let has_read = |open: &Open| matches!(open.reply, OpenReply::Reading(mark, _) if live.read_to >= Some(mark));
            if found.ended.is_some() || !live.open.front().is_some_and(has_read) {
                return found;
            }
        }
    }

    fn answers(&mut self, live: &mut Live<P>, cx: &mut Context<'_>) {
        while let Some(open) = live.open.front_mut() {
            // Whether the call replaced the plugin's values.
            let (answer, replaced) = match &mut open.reply {
                OpenReply::Reading(mark, answer) => {
                    if live.read_to < Some(*mark) {
                        break;
                    }
                    (std::mem::replace(answer, Ok(Answer::Done)), false)
                }
                OpenReply::Save(reply) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(Ok(state)) => {
                        self.last = Last::new(Some(state), &[], open.asked);
                        (Ok(Answer::Saved(Box::new(self.to_saved()))), false)
                    }
                    Poll::Ready(Err(error)) if has_no_state(&error) => {
                        (Ok(Answer::Saved(Box::new(self.to_saved()))), false)
                    }
                    Poll::Ready(Err(error)) => (Err(error), false),
                },
                OpenReply::Restore(reply, state) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(Ok(refused)) => {
                        self.last = Last::new(Some(state.clone()), &[], open.asked);
                        (Ok(Answer::Restored(refused)), true)
                    }
                    Poll::Ready(Err(error)) => (Err(error), true),
                },
                OpenReply::Preset(reply) => match Pin::new(reply).poll_in(cx) {
                    Poll::Pending => break,
                    Poll::Ready(answer) => (answer.map(|()| Answer::Done), true),
                },
                OpenReply::Setting(reply, setting) => match Pin::new(reply).poll_in(cx) {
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
                if matches!(open.reply, OpenReply::Preset(_)) && answer.is_ok() {
                    let reply = OpenReply::Save(P::save(&mut live.control));
                    live.open.push_back(Open {
                        call: None,
                        asked: now,
                        reply,
                    });
                }
                if let Some(mark) = live.read_values(now) {
                    live.open.push_front(Open {
                        call: open.call,
                        asked: open.asked,
                        reply: OpenReply::Reading(mark, answer),
                    });
                    continue;
                }
            }
            self.answer(open.call, answer);
        }
    }

    fn reports(&mut self, live: &mut Live<P>, cx: &mut Context<'_>) -> Found {
        let mut found = Found::default();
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
                        let mut knobs = lock(&self.knobs);
                        let is_on_way = self.slot.flags.is_value_on_way();
                        for (id, value) in values.into_iter().flatten() {
                            live.needs_reading |= knobs.follow(id, value, asked, is_on_way);
                        }
                        drop(knobs);
                        self.events.push_back(SlotEvent::ValuesRead);
                    }
                }
                Report::Notice(notice) => {
                    let asks = self.told(notice, live.read);
                    found.wants_restart |= asks.restart;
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
    fn told(&mut self, notice: Notice, read: Moment) -> Asks {
        let mut asks = Asks::default();
        match &notice {
            Notice::Edit {
                id,
                kind: tutti_plugin_types::EditKind::Value(value),
            } => asks.reading = lock(&self.knobs).edit(*id, *value, read),
            Notice::ParamsChanged { values: true, .. } => asks.reading = true,
            Notice::Restart(reasons) => {
                asks.restart = reasons.intersects(RestartReasons::PORTS | RestartReasons::LATENCY);
                if !reasons.contains(RestartReasons::RELOAD) {
                    return asks;
                }
            }
            _ => {}
        }
        self.events.push_back(SlotEvent::Notice(notice));
        asks
    }

    /// The one way an instance goes that no other takes the place of, whatever the reason:
    /// [`SlotEvent::Ended`] says it. The processor goes with it, and every call it had not
    /// answered fails.
    fn gone(&mut self, open: VecDeque<Open>, call: Option<CallId>, error: Error) -> Life<P, F> {
        self.slot.is_there.store(false, Ordering::Relaxed);
        self.has_dead_processor = true;
        self.drop_dead_processor();
        for open in open {
            // Done, and only its reading had not come: `last` has it, and the next instance gets
            // it.
            let answer = match open.reply {
                OpenReply::Reading(_, answer) => answer,
                _ => Err(error.clone()),
            };
            self.answer(open.call, answer);
        }
        self.answer(call, Err(error.clone()));
        self.events.push_back(SlotEvent::Ended(error));
        Life::Empty
    }

    fn step(
        &mut self,
        step: Step<P, F>,
        call: Option<CallId>,
        cx: &mut Context<'_>,
    ) -> (Life<P, F>, bool) {
        let stay = |step| (Life::Moving(step, call), false);
        let go = |step| (Life::Moving(step, call), true);
        match step {
            Step::Answering(old, then) => self.answering(old, then, call, cx),
            Step::Saving {
                mut reply,
                asked,
                mut old,
                new,
            } => {
                // What was edited since the save goes over it, and the old one's end does not end
                // the install.
                self.look_at_old(&mut old, cx);
                let error = match Pin::new(&mut reply).poll_in(cx) {
                    Poll::Pending if old.is_some() => {
                        return stay(Step::Saving {
                            reply,
                            asked,
                            old,
                            new,
                        });
                    }
                    Poll::Pending => None,
                    Poll::Ready(Ok(state)) => {
                        self.last = Last::new(Some(state), &[], asked);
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
                    self.gone(live.open, None, error);
                }
                go(self.restore_into(old, new))
            }
            Step::Restoring {
                mut reply,
                mut old,
                new,
            } => {
                self.look_at_old(&mut old, cx);
                match Pin::new(&mut reply).poll_in(cx) {
                    Poll::Pending => stay(Step::Restoring { reply, old, new }),
                    Poll::Ready(Ok(())) => go(self.activate_new(old, new)),
                    Poll::Ready(Err(error)) => (self.failed(old, call, error), true),
                }
            }
            Step::Deactivating { mut reply, setup } => {
                match std::future::Future::poll(Pin::new(&mut reply), cx) {
                    Poll::Pending => stay(Step::Deactivating { reply, setup }),
                    Poll::Ready(answer) => self.deactivated(answer, setup, call),
                }
            }
            Step::Activating {
                mut reply,
                mut from,
            } => {
                if let From::New { old, .. } = &mut from {
                    self.look_at_old(old, cx);
                }
                match std::future::Future::poll(Pin::new(&mut reply), cx) {
                    Poll::Pending => stay(Step::Activating { reply, from }),
                    Poll::Ready(answer) => self.activated(answer, from, call),
                }
            }
            Step::Confirming { mut arrival, mark } => {
                if let From::New { old, .. } = &mut arrival.from {
                    self.look_at_old(old, cx);
                }
                loop {
                    match P::poll_report(&mut arrival.live.control, cx) {
                        Poll::Pending => return stay(Step::Confirming { arrival, mark }),
                        Poll::Ready(Report::ValuesRead { at, values }) if at >= mark => {
                            arrival.live.read_to = Some(at);
                            return match values {
                                Ok(values) => {
                                    (Life::Moving(Step::Arriving { arrival, values }, call), true)
                                }
                                Err(error) => (self.unready(arrival.from, call, error), true),
                            };
                        }
                        Poll::Ready(Report::ValuesRead { .. }) => {}
                        Poll::Ready(Report::Ended(exit)) => {
                            return (self.unready(arrival.from, call, ended_error(&exit)), true);
                        }
                        Poll::Ready(report) => arrival.live.early.push_back(report),
                    }
                }
            }
            Step::Arriving {
                mut arrival,
                values,
            } => {
                if let From::New { old, .. } = &mut arrival.from {
                    self.look_at_old(old, cx);
                }
                self.arrive(arrival, values, call)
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
            self.gone(live.open, None, error);
        }
    }

    /// The instance that was on its way failed: the old one plays on, or, where it was the same
    /// one again, it is gone.
    fn unready(&mut self, from: From<P>, call: Option<CallId>, error: Error) -> Life<P, F> {
        match from {
            From::New { old, .. } => self.failed(old, call, error),
            From::Same { .. } => self.gone(VecDeque::new(), call, error),
        }
    }

    fn answering(
        &mut self,
        mut old: Option<Live<P>>,
        then: Then<P>,
        call: Option<CallId>,
        cx: &mut Context<'_>,
    ) -> (Life<P, F>, bool) {
        if let Some(live) = &mut old {
            let found = self.look(live, cx);
            if let Some(error) = found.ended {
                let open = std::mem::take(&mut live.open);
                // An install goes on: what the new one gets is known.
                return match then {
                    Then::Install(..) => {
                        self.gone(open, None, error);
                        (Life::Moving(Step::Answering(None, then), call), true)
                    }
                    Then::Reactivate(_) => (self.gone(open, call, error), false),
                };
            }
        }
        let is_answered = old.as_ref().is_none_or(|live| live.open.is_empty());
        if !is_answered {
            return (Life::Moving(Step::Answering(old, then), call), false);
        }
        match then {
            Then::Install(new) => (Life::Moving(self.leave(old, new), call), true),
            Then::Reactivate(setup) => {
                let Some(live) = old else {
                    return (Life::Empty, false);
                };
                let slot = Arc::clone(&self.slot);
                let Some(mut place) = self.lock_place(&slot) else {
                    let then = Then::Reactivate(setup);
                    return (Life::Moving(Step::Answering(Some(live), then), call), false);
                };
                let taken = slot.put(&mut place, None);
                drop(place);
                let processor = taken.expect("a live plugin has its processor").processor;
                let mut live = live;
                Self::give_knobs(
                    &mut lock(&self.knobs),
                    &mut live.control,
                    &mut self.events,
                    &slot,
                );
                let reply = P::deactivate(live.control, processor);
                (
                    Life::Moving(Step::Deactivating { reply, setup }, call),
                    true,
                )
            }
        }
    }

    fn deactivated(
        &mut self,
        answer: Deactivation<P, F>,
        setup: Option<Setup>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        match answer {
            Ok(Deactivated {
                mut plugin,
                pending,
                ..
            }) => {
                // What a plugin in this process had still to say. The next activation reads the
                // values, so an edit among them needs no reading of its own.
                let read = lock(&self.knobs).now(false);
                while let Some(report) = P::left_over(&mut plugin) {
                    // A reading of the old activation's is no answer to the next one's.
                    if let Report::Notice(notice) = report {
                        self.told(notice, read);
                    }
                }
                let from = From::Same {
                    pending,
                    setup,
                    refused: None,
                };
                (Life::Moving(self.activate(plugin, from), call), true)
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
        answer: Activated<P, F>,
        from: From<P>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        let failed = match answer {
            Ok((control, processor)) => {
                return (self.confirm(control, processor, from, call), true);
            }
            Err(failed) => failed,
        };
        let (plugin, error) = failed.into_parts();
        match (from, plugin) {
            (
                From::Same {
                    pending,
                    setup: Some(_),
                    ..
                },
                Some(plugin),
            ) => {
                let from = From::Same {
                    pending,
                    setup: None,
                    refused: Some(error),
                };
                (Life::Moving(self.activate(plugin, from), call), true)
            }
            (from, _) => (self.unready(from, call, error), true),
        }
    }

    fn leave(&mut self, old: Option<Live<P>>, new: New<P>) -> Step<P, F> {
        match old {
            // Another plugin takes nothing of it, so nothing is saved.
            Some(mut old) if new.replacement.is_none() => {
                let mut knobs = lock(&self.knobs);
                Self::give_knobs(&mut knobs, &mut old.control, &mut self.events, &self.slot);
                let asked = self.moment(&knobs);
                drop(knobs);
                Step::Saving {
                    reply: P::save(&mut old.control),
                    asked,
                    old: Some(old),
                    new,
                }
            }
            old => self.restore_into(old, new),
        }
    }

    fn restore_into(&mut self, old: Option<Live<P>>, mut new: New<P>) -> Step<P, F> {
        match &self.last.state {
            // Another plugin does not get the last one's.
            Some(state) if new.replacement.is_none() => Step::Restoring {
                reply: new.plugin.restore_inactive(state),
                old,
                new,
            },
            _ => self.activate_new(old, new),
        }
    }

    fn activate_new(&self, old: Option<Live<P>>, new: New<P>) -> Step<P, F> {
        let from = From::New {
            old,
            id: new.plugin.plugin_id(),
            replacement: new.replacement,
        };
        self.activate(new.plugin, from)
    }

    fn activate(&self, plugin: P, from: From<P>) -> Step<P, F> {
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
            reply: plugin.activate::<F>(setup.clone()),
            from,
        }
    }

    /// Activated: its values in their order, then its settings. Then it is asked for what it has,
    /// which it answers once it has taken all of them.
    ///
    /// The cells are not taken here: the instance that still plays may get them from its blocks.
    fn confirm(
        &mut self,
        mut control: P::Control,
        processor: P::Processor<F>,
        mut from: From<P>,
        call: Option<CallId>,
    ) -> Life<P, F> {
        let mut knobs = lock(&self.knobs);
        let mut over = match &mut from {
            From::New {
                replacement: None, ..
            } => {
                let mut over = self.last.over.clone();
                over.extend(knobs.newer(self.last.at));
                over
            }
            // The knobs of another plugin's are not this one's.
            From::New { .. } => Vec::new(),
            From::Same { pending, .. } => std::mem::take(pending),
        };
        let now = self.moment(&knobs);
        drop(knobs);
        // Where the bypass is a parameter, it goes as a value, and the reading brings the knob it.
        let bypass_param = P::bypass_param(&control);
        let carried = match &from {
            From::New {
                replacement: Some(_),
                old: Some(old),
                ..
            } => self
                .bypass_knob(&old.control)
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
        let mut live = Live::new(control, now, VecDeque::new());
        if bypass_param.is_none() {
            let kept = std::mem::replace(&mut self.settings.bypass, bypass);
            self.tell(&mut live, Some(Setting::Bypass));
            self.settings.bypass = kept;
        }
        self.tell(&mut live, Some(Setting::Track));
        match live.read_values(now) {
            Some(mark) => {
                let arrival = Arrival {
                    live,
                    processor,
                    asked: now,
                    from,
                    changes: self.changes,
                };
                Life::Moving(Step::Confirming { arrival, mark }, call)
            }
            None => {
                let error = Error::new(ErrorKind::Gone, "the plugin cannot be asked");
                self.unready(from, call, error)
            }
        }
    }

    /// It takes over in one go, as soon as no block is in the way: the old one's blocks go on
    /// until then, and the first block after has the new one.
    fn arrive(
        &mut self,
        arrival: Arrival<P, F>,
        values: Vec<(ParamId, Normalized)>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        let slot = Arc::clone(&self.slot);
        let Some(mut place) = self.lock_place(&slot) else {
            let step = Step::Arriving { arrival, values };
            return (Life::Moving(step, call), false);
        };
        let Arrival {
            mut live,
            processor,
            asked,
            from,
            changes,
        } = arrival;
        let mut answer = Ok(Answer::Done);
        let mut is_replacement = false;
        let mut carried = None;
        let mut old = None;
        match from {
            From::New {
                id,
                replacement,
                old: last,
            } => {
                old = last;
                self.plugin = Some(id);
                if let Some(setup) = replacement {
                    // Looked at again: it can have been turned since the new one was told.
                    if self.settings.bypass.is_none() {
                        carried = old.as_ref().and_then(|old| self.bypass_knob(&old.control));
                    }
                    self.setup = setup;
                    is_replacement = true;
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
        // No block runs, and none begins: the place is locked.
        let knobs = Arc::clone(&self.knobs);
        let mut knobs = lock(&knobs);
        if is_replacement {
            let (made, params) = Knobs::new(&values);
            *knobs = made;
            self.params = params;
            self.driven.clear();
            self.last = Last::new(None, &[], knobs.now(false));
            self.events.push_back(SlotEvent::ParamsReplaced);
        } else {
            // Given to the old one, or turned while this one was asked.
            knobs.turn_again(asked);
            for &(id, value) in &values {
                live.needs_reading |= knobs.follow(id, value, asked, false);
            }
            self.make_knobs(&mut knobs, &values);
            // Not to be given a second time: a VST 3 plugin in a server takes a value given again
            // only when its controller has answered, and the first block would not have it.
            knobs.forget_writes_of(&values);
        }
        drop(knobs);
        if let Some(is_bypassed) = carried {
            match P::bypass_param(&live.control).and_then(|id| self.params.param(id)) {
                // A turn of the new one's knob, which the next block gives it.
                Some(knob) if (knob.load().get() >= 0.5) != is_bypassed => {
                    knob.store(bypass_value(is_bypassed));
                }
                Some(_) => {}
                None => {
                    self.settings.bypass = Some(is_bypassed);
                    self.tell(&mut live, Some(Setting::Bypass));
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
        let last_processor = slot.put(
            &mut place,
            Some(PlayingProcessor {
                processor,
                latency: activation.latency(),
                steady_time: Frame::ZERO,
            }),
        );
        self.has_dead_processor = false;
        drop(place);
        // The processor before the instance it is of.
        drop(last_processor);
        drop(old);
        if changes != self.changes {
            self.tell(&mut live, None);
        } else if P::bypass_param(&live.control).is_some() {
            // The knob is what is kept from here on.
            self.settings.bypass = None;
        }
        self.activation = Some(activation);
        self.events.push_back(SlotEvent::ValuesRead);
        self.events.push_back(SlotEvent::Started { latency });
        self.answer(call, answer);
        (Life::Live(live), true)
    }

    fn change_shape(&mut self) {
        self.slot.shape.fetch_add(1, Ordering::Relaxed);
        self.events.push_back(SlotEvent::NeedsNewProcessor);
    }

    /// The instance on its way failed. The old one, if there is one, never stopped.
    fn failed(&mut self, old: Option<Live<P>>, call: Option<CallId>, error: Error) -> Life<P, F> {
        let Some(live) = old else {
            self.answer(call, Err(error));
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
        mut processor: P::Processor<F>,
        call: Option<CallId>,
        error: Error,
    ) -> Life<P, F> {
        P::reset::<F>(&mut processor);
        self.tell(&mut live, None);
        let latency = P::activation(&live.control).latency();
        let slot = Arc::clone(&self.slot);
        // Nothing is in the place, so no block has the lock for longer than it takes to see it.
        let mut place = slot.lock();
        let last = slot.put(
            &mut place,
            Some(PlayingProcessor {
                processor,
                latency,
                steady_time: Frame::ZERO,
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
        self.events.push_back(SlotEvent::ParamsReplaced);
    }
}

impl<P: Instance, F: Float> Step<P, F> {
    /// The instance that plays while this step runs.
    fn playing_instance(&mut self) -> Option<&mut Live<P>> {
        match self {
            Step::Answering(old, _) | Step::Saving { old, .. } | Step::Restoring { old, .. } => {
                old.as_mut()
            }
            Step::Activating {
                from: From::New { old, .. },
                ..
            } => old.as_mut(),
            Step::Confirming { arrival, .. } | Step::Arriving { arrival, .. } => {
                match &mut arrival.from {
                    From::New { old, .. } => old.as_mut(),
                    From::Same { .. } => None,
                }
            }
            Step::Activating { .. } | Step::Deactivating { .. } => None,
        }
    }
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
struct Asks {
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
