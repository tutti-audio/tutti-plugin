//! The slot's main thread: the life of its plugin.

use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use tutti_buffers::Float;
use tutti_plugin_types::{
    Activation, Deactivated, Error, ErrorKind, Failed, Notice, ParamId, ParamInfo, PresetLocation,
    Reply, Report, RestartReasons, Setup, State, TrackInfo, ValueMark,
};
use tutti_rt_notify::Listener;
use tutti_units::{Frame, Latency, Normalized};

use crate::calls::{Answer, Call, CallId, Setting, SlotEvent};
use crate::fade::Joint;
use crate::hosting::{Activated, Deactivation};
use crate::knobs::{Knobs, Moment, SlotParams};
use crate::saved::{SavedParam, SavedSlot};
use crate::shared::{Playing, Shared};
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
    /// Told before its knobs were made.
    early: VecDeque<Report>,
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

/// The one that played, for as long as the new one may fail.
struct Old<P: Instance, F: Float> {
    live: Live<P>,
    processor: P::Processor<F>,
}

/// With the parameters it says it has.
struct New<P> {
    plugin: P,
    params: Vec<ParamId>,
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
    /// The old instance answers what it was asked. It still plays: this is the only step with a
    /// processor in the slot.
    Answering(Option<Live<P>>, Then<P>),
    Saving {
        reply: Reply<State>,
        asked: Moment,
        old: Old<P, F>,
        new: New<P>,
    },
    Restoring {
        reply: Reply<()>,
        old: Option<Old<P, F>>,
        new: New<P>,
    },
    Deactivating {
        reply: P::Deactivating<F>,
        setup: Option<Setup>,
    },
    Activating {
        reply: P::Activating<F>,
        from: From<P, F>,
    },
    /// It has a parameter with no knob. A knob is made with the value the plugin has, never with
    /// one made up, so the values are read first.
    Reading {
        control: P::Control,
        processor: P::Processor<F>,
        mark: ValueMark,
        early: VecDeque<Report>,
        from: From<P, F>,
    },
}

enum Then<P> {
    /// With its parameters, read while the old one plays.
    Install(P, Reply<Vec<Result<ParamInfo, Error>>>),
    Reactivate(Option<Setup>),
}

enum From<P: Instance, F: Float> {
    /// A new instance: it gets `Last` over what it restored.
    New {
        old: Option<Old<P, F>>,
        params: Vec<ParamId>,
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
/// inside the calls you make, so keep taking its events.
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
    pub(crate) slot: Arc<Shared<P::Processor<F>>>,
    calls: u64,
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
        drop(self.slot.put(None));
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
    /// An empty slot, with no parameters and no ports until the first [`install`](Self::install).
    #[must_use]
    pub fn new(setup: Setup) -> PluginSlot<P, F> {
        Self::from_saved(SavedSlot::default(), setup)
    }

    /// An empty slot with the ports and knobs it was saved with. They can be used before a plugin
    /// is there, and without one.
    #[must_use]
    pub fn from_saved(saved: SavedSlot, setup: Setup) -> PluginSlot<P, F> {
        let values: Vec<_> = saved.params.iter().map(|p| (p.id, p.value)).collect();
        let (knobs, params) = Knobs::new(&values);
        let last = Last::new(saved.state, &saved.params, knobs.now());
        PluginSlot {
            life: Life::Empty,
            setup,
            settings: Settings::default(),
            events: VecDeque::new(),
            params,
            knobs: Arc::new(Mutex::new(knobs)),
            last,
            activation: saved.activation,
            slot: Arc::new(Shared::new()),
            calls: 0,
            processors: 0,
            waker: Waker::noop().clone(),
            listener: None,
        }
    }

    /// Takes a loaded plugin and gives it everything the last instance had. The last one plays
    /// until this one is ready, and stays if this one fails.
    ///
    /// # Errors
    ///
    /// The plugin back, while another move runs.
    pub fn install(&mut self, mut instance: P) -> Result<Call<()>, Failed<P>> {
        let call = self.begin_call(Answer::done);
        let old = match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Empty => None,
            Life::Live(live) => Some(live),
            moving @ Life::Moving(..) => {
                self.life = moving;
                return Err(Failed::new(instance, busy()));
            }
        };
        let params = instance.params();
        let then = Then::Install(instance, params);
        self.life = Life::Moving(Step::Answering(old, then), Some(call.id));
        Ok(call)
    }

    /// Activates the plugin again with `setup`, which every later one also gets. A setup that it
    /// refuses is dropped, and it plays on with the old one.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while another move runs.
    pub fn configure(&mut self, setup: Setup) -> Result<Call<()>, Error> {
        let call = self.begin_call(Answer::done);
        match std::mem::replace(&mut self.life, Life::Empty) {
            Life::Empty => {
                self.setup = setup;
                self.answer(Some(call.id), Ok(Answer::Done));
            }
            Life::Live(live) => {
                let then = Then::Reactivate(Some(setup));
                self.life = Life::Moving(Step::Answering(Some(live), then), Some(call.id));
            }
            moving @ Life::Moving(..) => {
                self.life = moving;
                return Err(busy());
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
        let call = self.begin_call(Answer::saved);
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
            state: self.last.state.clone(),
            params,
            activation: self.activation.clone(),
        }
    }

    /// Gives the plugin the state and the knobs of `saved`, over what it has. With no plugin, the
    /// next one gets them. It answers with the values the plugin takes none of.
    ///
    /// # Errors
    ///
    /// [`Busy`](ErrorKind::Busy) while a move runs.
    pub fn restore(&mut self, saved: &SavedSlot) -> Result<Call<Vec<(ParamId, Error)>>, Error> {
        let call = self.begin_call(Answer::restored);
        let now = lock(&self.knobs).now();
        let last = Last::new(saved.state.clone(), &saved.params, now);
        if matches!(self.life, Life::Empty) {
            let mut knobs = lock(&self.knobs);
            // What was turned before goes under it, as it would have entered an instance.
            knobs.discard_writes();
            let last = Last {
                at: knobs.now(),
                ..last
            };
            for param in &saved.params {
                knobs.follow(param.id, param.value, last.at);
            }
            drop(knobs);
            self.last = last;
            self.answer(Some(call.id), Ok(Answer::Restored(Vec::new())));
        } else if let Some(mut state) = last.state {
            state.pending = last.over;
            self.ask(call.id, |control, _knobs| {
                OpenReply::Restore(P::restore(control, &state), state)
            })?;
        } else {
            // Saved before the plugin had a state: only knobs, which enter as knobs do.
            if !self.is_ready() {
                return Err(busy());
            }
            for (id, value) in last.over {
                if let Some(param) = self.params.param(id) {
                    param.store(value);
                }
            }
            self.answer(Some(call.id), Ok(Answer::Restored(Vec::new())));
        }
        Ok(call)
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
        if matches!(self.life, Life::Empty) {
            return Err(Error::new(ErrorKind::Gone, "no plugin is loaded"));
        }
        let call = self.begin_call(Answer::done);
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
        self.tell_live(Setting::Bypass);
    }

    /// Tells the plugin about the track it is on, and every later one.
    pub fn set_track(&mut self, track: &TrackInfo) {
        self.settings.track = Some(track.clone());
        self.tell_live(Setting::Track);
    }

    fn tell_live(&mut self, setting: Setting) {
        let mut life = std::mem::replace(&mut self.life, Life::Empty);
        if let Life::Live(live) | Life::Moving(Step::Answering(Some(live), _), _) = &mut life {
            self.tell(live, Some(setting));
        }
        self.life = life;
        self.waker.wake_by_ref();
    }

    /// The one place that tells an instance what the app has set: `only` one of the settings, or
    /// all of them for a new activation.
    fn tell(&mut self, live: &mut Live<P>, only: Option<Setting>) {
        let asked = lock(&self.knobs).now();
        let is_told = |setting| only.is_none_or(|only| only == setting);
        let bypass_knob = P::bypass_param(&live.control).and_then(|id| self.params.param(id));
        let bypass = self.settings.bypass;
        if let Some(knob) = bypass_knob {
            if let Some(is_bypassed) = bypass {
                knob.store(if is_bypassed {
                    Normalized::MAX
                } else {
                    Normalized::MIN
                });
                // The knob is what is kept from here on.
                self.settings.bypass = None;
            }
        } else if is_told(Setting::Bypass)
            && let Some(is_bypassed) = bypass
        {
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

    /// The ports, the layout and the latency of the newest activation, or those of
    /// [`from_saved`](Self::from_saved).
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
            self.params.clone(),
            self.processors,
            Joint::new(self.activation.as_ref().map(Activation::layout)),
        )
    }

    /// Whether no move runs, an install, a [`configure`](Self::configure) or a restart that the
    /// plugin asked for, so the next call is not refused as [`Busy`](ErrorKind::Busy). It does not
    /// say that a plugin is loaded.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        !matches!(self.life, Life::Moving(..))
    }

    pub(crate) fn is_open(&self, call: CallId) -> bool {
        let has = |live: &Live<P>| live.open.iter().any(|open| open.call == Some(call));
        match &self.life {
            Life::Empty => false,
            Life::Live(live) => has(live),
            Life::Moving(step, of) => {
                *of == Some(call) || matches!(step, Step::Answering(Some(live), _) if has(live))
            }
        }
    }

    /// Every call begins here. A move that could have ended does so first, so that only one that
    /// still runs refuses it. An instance that plays is not looked at: it could begin a restart of
    /// its own just now, and refuse the call that `wait_until_ready` was for.
    fn begin_call<T>(&mut self, take: fn(Answer) -> Option<T>) -> Call<T> {
        if !self.is_ready() {
            self.go_on();
        }
        self.waker.wake_by_ref();
        self.calls += 1;
        Call {
            id: CallId(self.calls),
            take,
        }
    }

    /// Takes the plugin forward, waking whoever polled last for what is left.
    pub(crate) fn go_on(&mut self) {
        let waker = self.waker.clone();
        self.advance(&mut Context::from_waker(&waker));
    }

    fn answer(&mut self, call: Option<CallId>, answer: Result<Answer, Error>) {
        if let Some(call) = call {
            self.events.push_back(SlotEvent::Answered { call, answer });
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
        Self::give_knobs(&mut knobs, &mut live.control, &mut self.events);
        let asked = knobs.now();
        let reply = ask(&mut live.control, knobs);
        live.open.push_back(Open {
            call: Some(call),
            asked,
            reply,
        });
        Ok(())
    }

    /// Gives the plugin every knob turned, from the main thread. Under the knobs' lock, so that a
    /// block cannot push a newer value that this one would then go over.
    fn give_knobs(knobs: &mut Knobs, control: &mut P::Control, events: &mut VecDeque<SlotEvent>) {
        knobs.take(|id, value| {
            if let Err(error) = P::set(control, id, value) {
                events.push_back(SlotEvent::Refused(Setting::Param(id), error));
            }
            true
        });
    }

    /// Every step the answers that are there allow. Everything goes through here, so one place
    /// moves the life.
    pub(crate) fn advance(&mut self, cx: &mut Context<'_>) {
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
        if self.params.has_writes() {
            let mut knobs = lock(&self.knobs);
            Self::give_knobs(&mut knobs, &mut live.control, &mut self.events);
            drop(knobs);
            self.slot.wake_blocks();
        }
        let found = self.look(&mut live, cx);
        if let Some(error) = found.ended {
            return (self.ended(live.open, None, error), false);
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
                let now = lock(&self.knobs).now();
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
                        for (id, value) in values.into_iter().flatten() {
                            knobs.follow(id, value, asked);
                        }
                        drop(knobs);
                        self.events.push_back(SlotEvent::ValuesRead);
                    }
                }
                Report::Notice(notice) => {
                    let asks = self.told(notice, live.read);
                    found.wants_restart |= asks.restart;
                    if asks.reading {
                        let now = lock(&self.knobs).now();
                        live.read_values(now);
                    }
                }
                // Something it said is gone, maybe a change of its values.
                Report::Lost(_) => {
                    let now = lock(&self.knobs).now();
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

    /// The processor goes with it, and every call it had not answered fails.
    fn ended(&mut self, open: VecDeque<Open>, call: Option<CallId>, error: Error) -> Life<P, F> {
        drop(self.slot.put(None));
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
                let ended = self.reports(&mut old.live, cx).ended.is_some();
                match Pin::new(&mut reply).poll_in(cx) {
                    Poll::Pending if !ended => stay(Step::Saving {
                        reply,
                        asked,
                        old,
                        new,
                    }),
                    Poll::Ready(Ok(state)) => {
                        self.last = Last::new(Some(state), &[], asked);
                        go(self.restore_into(Some(old), new))
                    }
                    Poll::Ready(Err(error)) if !ended && has_no_state(&error) => {
                        go(self.restore_into(Some(old), new))
                    }
                    Poll::Ready(Err(error)) if !ended && error.kind() != ErrorKind::Gone => {
                        (self.back(old, call, error), true)
                    }
                    _ => go(self.restore_into(None, new)),
                }
            }
            Step::Restoring {
                mut reply,
                old,
                new,
            } => match Pin::new(&mut reply).poll_in(cx) {
                Poll::Pending => stay(Step::Restoring { reply, old, new }),
                Poll::Ready(Ok(())) => go(self.activate(
                    new.plugin,
                    From::New {
                        old,
                        params: new.params,
                    },
                )),
                Poll::Ready(Err(error)) => (self.failed(old, call, error), true),
            },
            Step::Deactivating { mut reply, setup } => {
                match std::future::Future::poll(Pin::new(&mut reply), cx) {
                    Poll::Pending => stay(Step::Deactivating { reply, setup }),
                    Poll::Ready(answer) => self.deactivated(answer, setup, call),
                }
            }
            Step::Activating { mut reply, from } => {
                match std::future::Future::poll(Pin::new(&mut reply), cx) {
                    Poll::Pending => stay(Step::Activating { reply, from }),
                    Poll::Ready(answer) => self.activated(answer, from, call),
                }
            }
            Step::Reading {
                mut control,
                processor,
                mark,
                mut early,
                from,
            } => loop {
                let error = match P::poll_report(&mut control, cx) {
                    Poll::Pending => {
                        return stay(Step::Reading {
                            control,
                            processor,
                            mark,
                            early,
                            from,
                        });
                    }
                    Poll::Ready(Report::ValuesRead { at, .. }) if at < mark => continue,
                    Poll::Ready(Report::ValuesRead {
                        values: Ok(values), ..
                    }) => {
                        self.make_knobs(&values);
                        return (self.arrive(control, processor, from, early, call), true);
                    }
                    Poll::Ready(Report::ValuesRead {
                        values: Err(error), ..
                    }) => error,
                    Poll::Ready(Report::Ended(exit)) => ended_error(&exit),
                    Poll::Ready(report) => {
                        early.push_back(report);
                        continue;
                    }
                };
                let old = match from {
                    From::New { old, .. } => old,
                    From::Same { .. } => None,
                };
                return (self.failed(old, call, error), true);
            },
        }
    }

    fn answering(
        &mut self,
        mut old: Option<Live<P>>,
        mut then: Then<P>,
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
                        self.ended(open, None, error);
                        (Life::Moving(Step::Answering(None, then), call), true)
                    }
                    Then::Reactivate(_) => (self.ended(open, call, error), false),
                };
            }
        }
        let is_answered = old.as_ref().is_none_or(|live| live.open.is_empty());
        match &mut then {
            Then::Install(_, reply) => {
                let params = match Pin::new(&mut *reply).poll_in(cx) {
                    Poll::Ready(params) => params,
                    Poll::Pending => {
                        return (Life::Moving(Step::Answering(old, then), call), false);
                    }
                };
                let Then::Install(plugin, _) = then else {
                    unreachable!("matched above");
                };
                match params {
                    Err(error) => {
                        drop(plugin);
                        self.answer(call, Err(error));
                        (old.map_or(Life::Empty, Life::Live), true)
                    }
                    Ok(params) if !is_answered => {
                        let then = Then::Install(plugin, Reply::ready(Ok(params)));
                        (Life::Moving(Step::Answering(old, then), call), false)
                    }
                    Ok(params) => {
                        let params = params.into_iter().flatten().map(|p| p.id()).collect();
                        let step = self.leave(old, New { plugin, params });
                        (Life::Moving(step, call), true)
                    }
                }
            }
            Then::Reactivate(_) if !is_answered => {
                (Life::Moving(Step::Answering(old, then), call), false)
            }
            Then::Reactivate(setup) => {
                let setup = setup.take();
                let Some(live) = old else {
                    return (Life::Empty, false);
                };
                let (old, _) = self.take_out(live);
                let reply = P::deactivate(old.live.control, old.processor);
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
                let read = lock(&self.knobs).now();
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
                let now = lock(&self.knobs).now();
                let old = both.map(|(control, processor)| Old {
                    live: Live::new(control, now, VecDeque::new()),
                    processor,
                });
                (self.failed(old, call, error), true)
            }
        }
    }

    fn activated(
        &mut self,
        answer: Activated<P, F>,
        from: From<P, F>,
        call: Option<CallId>,
    ) -> (Life<P, F>, bool) {
        match (answer, from) {
            (Ok((mut control, processor)), From::New { old, params })
                if !lock(&self.knobs).has_all(&params) =>
            {
                let from = From::New { old, params };
                match P::read_values(&mut control) {
                    Ok(mark) => {
                        let step = Step::Reading {
                            control,
                            processor,
                            mark,
                            early: VecDeque::new(),
                            from,
                        };
                        (Life::Moving(step, call), true)
                    }
                    Err(error) => {
                        let From::New { old, .. } = from else {
                            unreachable!("made above");
                        };
                        (self.failed(old, call, error), true)
                    }
                }
            }
            (Ok((control, processor)), from) => {
                let life = self.arrive(control, processor, from, VecDeque::new(), call);
                (life, true)
            }
            (Err(failed), From::New { old, .. }) => {
                let (_, error) = failed.into_parts();
                (self.failed(old, call, error), true)
            }
            (Err(failed), From::Same { pending, setup, .. }) => match failed.into_parts() {
                (Some(plugin), error) if setup.is_some() => {
                    let from = From::Same {
                        pending,
                        setup: None,
                        refused: Some(error),
                    };
                    (Life::Moving(self.activate(plugin, from), call), true)
                }
                (_, error) => (self.failed(None, call, error), true),
            },
        }
    }

    /// From here on nothing plays, and what was set before is in the instance.
    fn take_out(&mut self, mut live: Live<P>) -> (Old<P, F>, Moment) {
        let taken = self
            .slot
            .put(None)
            .expect("a live plugin has its processor");
        let mut knobs = lock(&self.knobs);
        Self::give_knobs(&mut knobs, &mut live.control, &mut self.events);
        let now = knobs.now();
        let old = Old {
            live,
            processor: taken.processor,
        };
        (old, now)
    }

    fn leave(&mut self, old: Option<Live<P>>, new: New<P>) -> Step<P, F> {
        let Some(live) = old else {
            return self.restore_into(None, new);
        };
        let (mut old, asked) = self.take_out(live);
        Step::Saving {
            reply: P::save(&mut old.live.control),
            asked,
            old,
            new,
        }
    }

    fn restore_into(&mut self, old: Option<Old<P, F>>, mut new: New<P>) -> Step<P, F> {
        match &self.last.state {
            Some(state) => Step::Restoring {
                reply: new.plugin.restore_inactive(state),
                old,
                new,
            },
            None => self.activate(
                new.plugin,
                From::New {
                    old,
                    params: new.params,
                },
            ),
        }
    }

    fn activate(&self, plugin: P, from: From<P, F>) -> Step<P, F> {
        let setup = match &from {
            From::Same {
                setup: Some(setup), ..
            } => setup,
            _ => &self.setup,
        };
        Step::Activating {
            reply: plugin.activate::<F>(setup.clone()),
            from,
        }
    }

    /// Activated: its values in their order, then its settings, then it may play. Only from here
    /// on is the old one given up.
    fn arrive(
        &mut self,
        mut control: P::Control,
        processor: P::Processor<F>,
        from: From<P, F>,
        early: VecDeque<Report>,
        call: Option<CallId>,
    ) -> Life<P, F> {
        let mut answer = Ok(Answer::Done);
        let over = match from {
            From::New { .. } => {
                let mut over = self.last.over.clone();
                over.extend(lock(&self.knobs).newer(self.last.at));
                over
            }
            From::Same {
                pending,
                setup,
                refused,
            } => {
                if let Some(setup) = setup {
                    self.setup = setup;
                }
                if let Some(error) = refused {
                    answer = Err(error);
                }
                pending
            }
        };
        {
            let mut knobs = lock(&self.knobs);
            for (id, value) in over {
                if let Err(error) = P::set(&mut control, id, value) {
                    self.events
                        .push_back(SlotEvent::Refused(Setting::Param(id), error));
                }
            }
            // Those turned since go over them.
            Self::give_knobs(&mut knobs, &mut control, &mut self.events);
        }
        let activation = P::activation(&control).clone();
        // `make_knobs` has raised the shape already if the parameters are others.
        let is_other = self.activation.as_ref().is_none_or(|old| {
            old.ports() != activation.ports() || old.layout() != activation.layout()
        });
        if is_other {
            self.change_shape();
        }
        let now = lock(&self.knobs).now();
        let mut live = Live::new(control, now, early);
        live.read_values(now);
        self.tell(&mut live, None);
        self.play(processor, activation.latency());
        self.activation = Some(activation);
        self.events.push_back(SlotEvent::Restarted);
        self.answer(call, answer);
        Life::Live(live)
    }

    fn play(&mut self, processor: P::Processor<F>, latency: Latency) {
        self.slot.put(Some(Playing {
            processor,
            latency,
            steady_time: Frame::ZERO,
        }));
    }

    fn change_shape(&mut self) {
        self.slot
            .shape
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.events.push_back(SlotEvent::NeedsNewProcessor);
    }

    fn failed(&mut self, old: Option<Old<P, F>>, call: Option<CallId>, error: Error) -> Life<P, F> {
        match old {
            Some(old) => self.back(old, call, error),
            None => {
                // A call says it too; a restart the plugin asked for has only this.
                self.events.push_back(SlotEvent::Failed(error.clone()));
                self.answer(call, Err(error));
                Life::Empty
            }
        }
    }

    /// The old one plays on, reset, since Note Offs passed it by. The knobs turned meanwhile enter
    /// at the next look.
    fn back(
        &mut self,
        Old {
            mut live,
            mut processor,
        }: Old<P, F>,
        call: Option<CallId>,
        error: Error,
    ) -> Life<P, F> {
        P::reset::<F>(&mut processor);
        self.tell(&mut live, None);
        let latency = P::activation(&live.control).latency();
        self.play(processor, latency);
        self.answer(call, Err(error));
        Life::Live(live)
    }

    /// The knobs are made here, once an install cannot fail any more, or by `from_saved`. A plugin
    /// with a parameter that has none gets new ones: with the values of the old knobs, and with
    /// what the plugin has where there was none. A parameter that cannot be read has no knob.
    fn make_knobs(&mut self, found: &[(ParamId, Normalized)]) {
        let mut knobs = lock(&self.knobs);
        let ids: Vec<_> = found.iter().map(|&(id, _)| id).collect();
        if knobs.has_all(&ids) {
            return;
        }
        let newer = knobs.newer(self.last.at);
        let values: Vec<_> = found
            .iter()
            .map(|&(id, read)| (id, knobs.value(id).unwrap_or(read)))
            .collect();
        let (made, params) = Knobs::new(&values);
        *knobs = made;
        self.last.at = knobs.now();
        self.last.over.extend(newer);
        drop(knobs);
        self.params = params;
        self.change_shape();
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
