//! The plugins of this server and the answers to what the client asks of them, all on the main
//! thread.

mod active;
#[cfg(feature = "ara")]
mod ara;
#[cfg(not(feature = "ara"))]
#[path = "plugins/no_ara.rs"]
mod ara;
mod editor;
#[cfg(feature = "in-app")]
mod end;
mod front;
mod run_loop;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::sync::Arc;

use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_host::tutti_plugin_db::{Format, PluginId};
use tutti_plugin_host::{Controller, Plugin};
use tutti_plugin_types::{EditKind, Error, ErrorKind, InstanceId, Notice, ParamId, Reply, Setup};
use tutti_plugin_types::{Host, PluginSource, TryWaitError};
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{Answer, Ask, Hello, Message, PROTOCOL, Refused, Request, VERSION};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_units::Normalized;

use crate::audio::AudioSignals;
use crate::os::{CurrentWorkgroup, Waker};
use crate::plugins::active::{ActivationEnd, Active};
use crate::plugins::editor::EditorPlacement;
#[cfg(all(target_os = "macos", feature = "in-app"))]
pub(crate) use crate::plugins::editor::{opens_asked_again, set_open_limit};
pub(crate) use crate::plugins::front::{Editors, Fronted, Loads, Outbox};

/// One loaded plugin.
struct Instance {
    /// What its wake and its audio thread raise.
    signal: Arc<AudioSignals>,
    state: State,
    /// Its editor's window, while open.
    window: editor::Slot,
    /// Its bind, if it has one. After `state`: the plugin is dropped first.
    ara: ara::Extension,
    /// The parameters its user edited since the plugin was loaded, or since it last began to load a
    /// state: those a state does not replace.
    edits: Edits,
}

/// The last value the user gave each parameter. `None` once the plugin has reported that its values
/// changed after that: the plugin's own value is then the one an activation gives it.
type Edits = BTreeMap<ParamId, Option<Normalized>>;

/// A plugin that is being loaded. It answers when it is there, which for an Audio Unit is after the
/// main loop has run.
struct PendingLoad {
    id: InstanceId,
    call: u64,
    signal: Arc<AudioSignals>,
    reply: Reply<Plugin>,
}

#[cfg(all(target_os = "macos", feature = "in-app"))]
impl Instance {
    fn describe(&mut self) -> String {
        let state = match &self.state {
            State::Inactive(_) => "inactive",
            State::Active(active) if active.requested_end.is_some() => "ending",
            State::Active(_) => "active",
        };
        let window = self.window.describe();
        let open = match self.editor().and_then(|mut editor| editor.open_trace()) {
            Some(trace) => format!(", last open: {trace}"),
            None => String::new(),
        };
        format!("{state}, {window}, {}{open}", self.signal.describe())
    }
}

enum State {
    Inactive(Plugin),
    Active(Box<Active>),
}

pub(crate) struct Plugins {
    main: MainThreadMarker,
    /// Where answers and notices go.
    outbox: Outbox,
    /// Wakes the main loop, for the plugins' signals.
    waker: Waker,
    /// What the front says of this connection.
    fronted: Fronted,
    /// By the client's ids.
    plugins: HashMap<InstanceId, Instance>,
    pending_loads: Vec<PendingLoad>,
    /// The editors that are being opened.
    pending_opens: Vec<editor::PendingOpen>,
    /// The editors their user or their plugin has closed, until [`finish`](Plugins::finish) ends
    /// them.
    editors_to_close: Vec<InstanceId>,
    /// The calls taken and not answered, by number, for [`describe`](Plugins::describe).
    #[cfg(feature = "in-app")]
    unanswered: BTreeMap<u64, &'static str>,
    /// The app's audio workgroup.
    workgroup: CurrentWorkgroup,
    /// The ARA objects that are no plugin's.
    ara: ara::Ara,
}

impl Plugins {
    pub(crate) fn new(
        main: MainThreadMarker,
        outbox: Outbox,
        waker: Waker,
        fronted: Fronted,
    ) -> Plugins {
        Plugins {
            main,
            outbox,
            waker,
            fronted,
            plugins: HashMap::new(),
            pending_loads: Vec::new(),
            pending_opens: Vec::new(),
            editors_to_close: Vec::new(),
            #[cfg(feature = "in-app")]
            unanswered: BTreeMap::new(),
            workgroup: CurrentWorkgroup::new(),
            ara: Default::default(),
        }
    }

    /// What ends the waits for the client's audio, for the thread that sees the client go.
    pub(crate) fn ara_audio_ends(&self) -> ara::Ends {
        self.ara.ends()
    }

    /// Sends the first message, which says what this server speaks; false when it cannot be.
    pub(crate) fn send_hello(&mut self) -> bool {
        let hello = Hello {
            protocol: PROTOCOL,
            version: VERSION.to_owned(),
        };
        wire::encode("hello", &hello).is_ok_and(|bytes| self.outbox.send(bytes))
    }

    /// Takes one request; false for one that cannot be read. A client that is gone is found by the
    /// reader.
    pub(crate) fn request(&mut self, message: &[u8], handles: Vec<OwnedHandle>) -> bool {
        let Ok(Request { call, plugin, ask }) = wire::decode(message) else {
            return false;
        };
        // Before anything of the call runs: its limit counts from here.
        if let Some(on_take) = &self.fronted.on_take {
            on_take(call);
        }
        let name = ask.name();
        #[cfg(feature = "in-app")]
        self.unanswered.insert(call, name);
        if let Some(refused) = self.fronted.refusal(&ask) {
            self.send_answer(name, call, plugin, Err(refused));
            return true;
        }
        let ask = match ask {
            Ask::Ara(ask) => return self.ara_request(plugin, call, ask, handles),
            ask => ask,
        };
        // Before a value is read, the controller is told what the blocks gave the plugin, as a take tells it: an
        // answer to a block that the client has seen is then in the value.
        // What is read here is ordered with the notices: those from before the read go ahead of
        // its answer, and none from after it.
        let is_read_values = matches!(ask, Ask::ReadValues);
        let load_turn = match &ask {
            Ask::Restore(_, _, turn) | Ask::LoadPreset { turn, .. } => Some(*turn),
            _ => None,
        };
        let is_restore = load_turn.is_some();
        if is_read_values || is_restore || matches!(ask, Ask::Value { .. } | Ask::IsBypassed) {
            self.send_notices(plugin);
        }
        // An edit made while the plugin loads the state is not replaced by it.
        let edits_before = match self.plugins.get_mut(&plugin) {
            Some(instance) if is_restore => std::mem::take(&mut instance.edits),
            _ => Edits::new(),
        };
        let answer = match ask {
            // Answered once the audio thread has stopped.
            Ask::Deactivate { pending } => {
                if let Some(turn) = pending.iter().map(|&(.., turn)| turn).max() {
                    self.heard(plugin, turn);
                }
                let requested = self
                    .request_end(plugin, call, ActivationEnd::Deactivate)
                    .and_then(|()| self.active("deactivate", plugin));
                match requested {
                    Ok(active) => {
                        active.client_pending = pending;
                        return true;
                    }
                    Err(error) => Err(error),
                }
            }
            Ask::Close if self.is_active(plugin) => {
                match self.request_end(plugin, call, ActivationEnd::Close) {
                    Ok(()) => return true,
                    Err(error) => Err(error),
                }
            }
            // Answered once the plugin is there.
            Ask::Load {
                file,
                id,
                host_name,
                host_version,
            } => match source(file, id) {
                Ok(source) => {
                    self.load(plugin, call, source, (host_name, host_version));
                    return true;
                }
                Err(error) => Err(error),
            },
            // Answered once the editor is open.
            Ask::OpenEditor { title } => {
                match self.open_editor(plugin, call, EditorPlacement::OwnWindow(&title)) {
                    Ok(()) => return true,
                    Err(error) => Err(error),
                }
            }
            Ask::OpenEditorIn { parent, scale } => {
                match self.open_editor(plugin, call, EditorPlacement::InParent(parent, scale)) {
                    Ok(()) => return true,
                    Err(error) => Err(error),
                }
            }
            ask => {
                self.begin_call(plugin);
                let answer = self.answer_request(plugin, ask, handles);
                self.end_call(plugin);
                answer
            }
        };
        // As an app takes after each of its own calls: a notice raised on this thread runs no wake.
        let has_new_values = !is_read_values && self.send_notices(plugin);
        if is_restore
            && answer.is_err()
            && let Some(instance) = self.plugins.get_mut(&plugin)
        {
            for (id, value) in edits_before {
                let value = value.filter(|_| !has_new_values);
                instance.edits.entry(id).or_insert(value);
            }
        }
        self.send_answer(name, call, plugin, answer);
        true
    }

    /// Does what the plugins that raised their signals wait for; true when there was one.
    pub(crate) fn handle_wakes(&mut self) -> bool {
        let raised: Vec<InstanceId> = self
            .plugins
            .iter()
            .filter(|(_, instance)| instance.signal.take_raised())
            .map(|(&id, _)| id)
            .collect();
        for &id in &raised {
            self.send_notices(id);
        }
        // After the signals are taken: one raised from here on is seen by the next look.
        let loaded = self.finish_loads();
        let opened = self.finish_opens();
        let documents = self.ara_attend();
        !raised.is_empty() || loaded || opened || documents
    }

    /// Ends what is to end: the activations whose audio threads have let them go on, then the
    /// editors that were closed. Only the main loop's pass calls this, with no plugin on the stack
    /// ([`Served`](crate::os::Served)).
    pub(crate) fn finish(&mut self) {
        let loaded: Vec<InstanceId> = self.plugins.keys().copied().collect();
        for id in loaded {
            self.advance_activation(id);
        }
        for plugin in std::mem::take(&mut self.editors_to_close) {
            self.close_ended_editor(plugin);
        }
    }

    fn send_answer(
        &mut self,
        name: &str,
        call: u64,
        plugin: InstanceId,
        answer: Result<Answer, Error>,
    ) {
        #[cfg(feature = "in-app")]
        self.unanswered.remove(&call);
        let message = Message::Answer {
            call,
            plugin,
            answer,
        };
        let bytes = wire::encode(name, &message).or_else(|error| {
            wire::encode(
                name,
                &Message::Answer {
                    call,
                    plugin,
                    answer: Err(error),
                },
            )
        });
        if let Ok(bytes) = bytes {
            let _ = self.outbox.send(bytes);
        }
    }

    fn send_message(&mut self, message: &Message) {
        if let Ok(bytes) = wire::encode("notices", message) {
            let _ = self.outbox.send(bytes);
        }
    }

    /// Takes what `plugin` told its host and sends it, with what its controller now reads. Returns
    /// whether the plugin reported that its values changed.
    fn send_notices(&mut self, plugin: InstanceId) -> bool {
        let Some(instance) = self.plugins.get_mut(&plugin) else {
            return false;
        };
        let (notices, status, mark) = match &mut instance.state {
            State::Inactive(loaded) => (loaded.take_notices(), None, None),
            State::Active(active) => {
                let mark = active.newly_reached_mark(&instance.signal);
                let (notices, status) = active.take_notices_and_counts();
                (notices, status, mark)
            }
        };
        let has_new_values = self.send_notice_list(plugin, notices);
        if let Some(mark) = mark {
            self.send_message(&Message::Reached { plugin, mark });
        }
        if let Some(counts) = status {
            self.send_message(&Message::Status { plugin, counts });
        }
        has_new_values
    }

    /// Sends `notices`, but for the change of a run loop, which the server serves and the client
    /// has no use for. Returns whether a change of the plugin's values is among them.
    fn send_notice_list(&mut self, plugin: InstanceId, mut notices: Vec<Notice>) -> bool {
        notices.retain(|notice| *notice != Notice::RunLoopChanged);
        self.editor_notices(plugin, &mut notices);
        let has_new_values = notices
            .iter()
            .any(|notice| matches!(notice, Notice::ParamsChanged { values: true, .. }));
        if let Some(instance) = self.plugins.get_mut(&plugin) {
            // Notices about the plugin come before the edits, so the edits of this list are not
            // older than its values change.
            if has_new_values {
                instance.edits.values_mut().for_each(|value| *value = None);
            }
            instance
                .edits
                .extend(notices.iter().filter_map(|notice| match *notice {
                    Notice::Edit {
                        id,
                        kind: EditKind::Value(value),
                    } => Some((id, Some(value))),
                    _ => None,
                }));
        }
        if !notices.is_empty() {
            let turns = self.turns_of_edits(plugin, &notices);
            self.send_message(&Message::Notices {
                plugin,
                notices,
                turns,
            });
        }
        has_new_values
    }

    /// The turn of each value an edit among `notices` has.
    fn turns_of_edits(&mut self, id: InstanceId, notices: &[Notice]) -> Vec<u64> {
        let Some(State::Active(active)) = self.plugins.get_mut(&id).map(|i| &mut i.state) else {
            return Vec::new();
        };
        let Ok(controller) = active.controller() else {
            return Vec::new();
        };
        notices
            .iter()
            .filter_map(|notice| match *notice {
                Notice::Edit {
                    id,
                    kind: EditKind::Value(_),
                } => Some(controller.turn_of_value(id)),
                _ => None,
            })
            .collect()
    }

    /// The controller of `id`, while it is active.
    fn controller(&mut self, id: InstanceId) -> Option<&mut Controller> {
        match self.plugins.get_mut(&id).map(|i| &mut i.state) {
            Some(State::Active(active)) => active.controller().ok(),
            _ => None,
        }
    }

    fn begin_call(&mut self, id: InstanceId) {
        if let Some(controller) = self.controller(id) {
            controller.begin_call();
        }
    }

    fn end_call(&mut self, id: InstanceId) {
        if let Some(controller) = self.controller(id) {
            controller.end_call();
        }
    }

    fn heard(&mut self, id: InstanceId, turn: u64) {
        if let Some(controller) = self.controller(id) {
            controller.heard(turn);
        }
    }

    fn is_active(&self, id: InstanceId) -> bool {
        matches!(
            self.plugins.get(&id),
            Some(Instance {
                state: State::Active(_),
                ..
            })
        )
    }

    fn active(&mut self, name: &str, id: InstanceId) -> Result<&mut Active, Error> {
        match self
            .plugins
            .get_mut(&id)
            .map(|instance| &mut instance.state)
        {
            Some(State::Active(active)) => Ok(active),
            _ => Err(closed(name)),
        }
    }

    /// Records that the activation of `id` is to end, which [`finish`](Plugins::finish) does once
    /// its audio thread has stopped.
    fn request_end(
        &mut self,
        id: InstanceId,
        call: u64,
        end_kind: ActivationEnd,
    ) -> Result<(), Error> {
        self.active(end_kind.name(), id)?.requested_end = Some((call, end_kind));
        Ok(())
    }

    /// Takes the next step of an activation that is ending, if its audio thread lets it.
    fn advance_activation(&mut self, id: InstanceId) {
        let Some(Instance {
            signal,
            state: State::Active(active),
            ..
        }) = self.plugins.get_mut(&id)
        else {
            return;
        };
        active.join_if_stopped(signal);
        if active.is_abandoned {
            // The host's drop of a controller waits for a block in flight, which the main thread must not.
            // Not merely between blocks, as the thread may start one: its end wakes this thread.
            if signal.is_stopped() {
                drop(active.controller.take());
            }
            if active.controller.is_none() && active.processor.is_some() {
                self.plugins.remove(&id);
            }
            return;
        }
        if active.requested_end.is_none() || active.processor.is_none() {
            return;
        }
        // What the audio thread stored after its last answer, which the client may have read and
        // ended the activation on, goes ahead of the answer to the end: the mark, and what that
        // block left for the controller. The thread is joined, so all of it is here.
        self.send_notices(id);
        // What the client set that may have reached no block, so that the plugin keeps it.
        if let Some(State::Active(active)) = self.plugins.get_mut(&id).map(|i| &mut i.state) {
            let pending = std::mem::take(&mut active.client_pending);
            if let Ok(controller) = active.controller() {
                for (param, value, turn) in pending {
                    // It was set before: one the plugin takes no longer is lost with it. One that
                    // something newer has replaced is not set.
                    let _ = controller.set_at(param, value, turn);
                }
            }
        }
        let Some(Instance {
            signal,
            state: State::Active(active),
            window,
            ara,
            mut edits,
        }) = self.plugins.remove(&id)
        else {
            return;
        };
        // An edit that something newer has replaced is not given again to the next activation: the
        // plugin's own value is.
        for (&param, value) in &mut edits {
            if active.is_edit_replaced(param) {
                *value = None;
            }
        }
        let Some(ended) = active.finish() else {
            return;
        };
        if let Some(mut plugin) = ended.plugin {
            let notices = plugin.take_notices();
            let state = State::Inactive(plugin);
            let instance = Instance {
                signal,
                state,
                window,
                ara,
                edits,
            };
            self.plugins.insert(id, instance);
            self.send_notice_list(id, notices);
        }
        self.send_answer(ended.end_kind.name(), ended.call, id, ended.answer);
    }

    fn answer_request(
        &mut self,
        id: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
    ) -> Result<Answer, Error> {
        let name = ask.name();
        match ask {
            Ask::SetWorkgroup(workgroup) => self.set_workgroup(workgroup.as_deref()),
            Ask::Abandon => {
                self.active(name, id)?.is_abandoned = true;
                // Now: the plugin stays until its audio thread has stopped, and the app can no
                // longer ask to close its editor.
                self.close_editor(id);
                // The app may keep its processor. The thread's end wakes this one, which then
                // drops the controller.
                if let Some(Instance {
                    signal,
                    state: State::Active(active),
                    ..
                }) = self.plugins.get(&id)
                {
                    active.stop(signal);
                }
                Ok(Answer::Done)
            }
            Ask::SetValues { mark, values } => self.set_values(name, id, mark, &values),
            Ask::ReadValues => self.read_values(name, id),
            Ask::Blocked => Ok(Answer::Blocked(
                self.plugins
                    .values()
                    .filter_map(|instance| instance.signal.time_in_current_block())
                    .max()
                    .map(|time| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)),
            )),
            Ask::Activate {
                setup,
                wide,
                edits,
                room,
            } => self.activate(name, id, setup, wide, (edits, room), handles),
            ask @ (Ask::EditorSize
            | Ask::EditorCanResize
            | Ask::EditorAdjustSize { .. }
            | Ask::EditorSetSize { .. }
            | Ask::EditorSetScale { .. }) => self.handle_size_request(id, &ask),
            Ask::RunMenuItem(action) => self.run_menu_item(id, action),
            Ask::CloseEditor => {
                if !self.plugins.contains_key(&id) {
                    return Err(closed(name));
                }
                self.close_editor(id);
                Ok(Answer::Done)
            }
            ask => self.call_plugin(name, id, ask),
        }
    }

    /// Starts to load a plugin, and answers `call` once it is there.
    fn load(
        &mut self,
        id: InstanceId,
        call: u64,
        source: PluginSource,
        (host_name, host_version): (String, String),
    ) {
        let on_audio_panic = Arc::clone(&self.fronted.on_audio_panic);
        let signal = Arc::new(AudioSignals::new(self.waker.clone(), on_audio_panic));
        let raise = Arc::clone(&signal);
        let host = Host::new(host_name, host_version).with_notify(move || raise.wake_main());
        let reply = match self.fronted.loads {
            Loads::Any => Plugin::load(source, &host, self.main),
            #[cfg(feature = "in-app")]
            Loads::SeparateAudioUnits => front::load_separate(source, &host, self.main),
        };
        self.pending_loads.push(PendingLoad {
            id,
            call,
            signal,
            reply,
        });
        self.finish_loads();
    }

    /// Takes the plugins that are there, and answers their loads; true when there was one.
    fn finish_loads(&mut self) -> bool {
        let mut any = false;
        for mut loading in std::mem::take(&mut self.pending_loads) {
            // Before the look: one raised after it wakes the main loop again.
            loading.signal.take_raised();
            let answer = match loading.reply.try_wait() {
                Ok(plugin) => Ok(self.add_plugin(loading.id, plugin, loading.signal)),
                Err(TryWaitError::Pending) => {
                    self.pending_loads.push(loading);
                    continue;
                }
                Err(TryWaitError::Failed(error)) => Err(error),
            };
            any = true;
            self.send_notices(loading.id);
            self.send_answer("load", loading.call, loading.id, answer);
        }
        any
    }

    fn add_plugin(
        &mut self,
        id: InstanceId,
        mut loaded: Plugin,
        signal: Arc<AudioSignals>,
    ) -> Answer {
        // A CLAP plugin and an Audio Unit are asked, which is cheap. A VST 3 plugin answers only by making its view,
        // which for many is their whole interface: it is taken to have one, and an open finds out.
        let editor = self.fronted.editors.can_open()
            && (loaded.format() == Format::Vst3 || loaded.editor().is_some());
        let (plugin_id, name) = (loaded.plugin_id(), loaded.name().to_owned());
        let vendor = loaded.vendor().map(str::to_owned);
        let version = loaded.version().map(str::to_owned);
        let instance = Instance {
            signal,
            state: State::Inactive(loaded),
            window: editor::Slot::default(),
            ara: ara::Extension::default(),
            edits: Edits::new(),
        };
        self.plugins.insert(id, instance);
        Answer::Loaded {
            editor,
            plugin_id,
            name,
            vendor,
            version,
        }
    }

    fn set_workgroup(&mut self, name: Option<&str>) -> Result<Answer, Error> {
        self.workgroup.set(name).map_err(|e| {
            let what = "set_workgroup: the server could not open the workgroup";
            Error::new(ErrorKind::Io, what).with_source(e)
        })?;
        Ok(Answer::Done)
    }

    /// Gives a VST 3 edit controller, then through it the processor, the values the app set; an
    /// Audio Unit the values its processor also gets with a block, since its window is told of no
    /// value a block brings.
    fn set_values(
        &mut self,
        name: &str,
        id: InstanceId,
        mark: u64,
        values: &[(ParamId, Normalized, u64)],
    ) -> Result<Answer, Error> {
        if let Some(turn) = values.iter().map(|&(.., turn)| turn).max() {
            self.heard(id, turn);
        }
        let Some(instance) = self.plugins.get_mut(&id) else {
            return Err(closed(name));
        };
        let State::Active(active) = &mut instance.state else {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "set: the plugin is not active",
            ));
        };
        active.controller_mark = active.controller_mark.max(mark);
        let is_asked_first = active.is_asked_first();
        let controller = active.controller()?;
        let mut refused = Vec::new();
        for &(param, value, turn) in values {
            let set = match is_asked_first {
                true => controller.set_at(param, value, turn),
                false => controller.set_controller_value_at(param, value, turn),
            };
            if set.is_err() {
                refused.push(Refused {
                    id: param,
                    turn,
                    before: controller.waiting_value(param),
                });
            }
        }
        // After the processor has them: a block that begins from here on says it has the mark.
        instance.signal.record_given_mark(active.controller_mark);
        Ok(Answer::ValuesSet { refused })
    }

    fn read_values(&mut self, name: &str, id: InstanceId) -> Result<Answer, Error> {
        let controller = self.active(name, id)?.controller()?;
        let params = controller.params()?;
        let values = params
            .into_iter()
            .flatten()
            .filter_map(|info| Some((info.id(), controller.value(info.id()).ok()?)))
            .collect();
        Ok(Answer::Values(values))
    }

    fn activate(
        &mut self,
        name: &str,
        id: InstanceId,
        setup: Setup,
        wide: bool,
        (edited, room): (Vec<ParamId>, u32),
        handles: Vec<OwnedHandle>,
    ) -> Result<Answer, Error> {
        let instance = self.plugins.remove(&id).ok_or_else(|| closed(name))?;
        let State::Inactive(plugin) = instance.state else {
            self.plugins.insert(id, instance);
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "activate: the plugin is active",
            ));
        };
        let Instance {
            signal,
            window,
            ara,
            mut edits,
            ..
        } = instance;
        let given: Vec<_> = edited
            .into_iter()
            .filter_map(|id| Some((id, *edits.get(&id)?)))
            .collect();
        let (state, answer) = if wide {
            active::activate::<f64>(
                id,
                plugin,
                setup,
                handles,
                (&given, room),
                &signal,
                self.workgroup.clone(),
            )
        } else {
            active::activate::<f32>(
                id,
                plugin,
                setup,
                handles,
                (&given, room),
                &signal,
                self.workgroup.clone(),
            )
        };
        // What an activation gave is from here on a value set like any other, which a later one
        // replaces: it is no edit to give again. An edit made from here on is one.
        if matches!(state, Some(State::Active(_))) {
            for (id, _) in &given {
                edits.remove(id);
            }
        }
        if let Some(state) = state {
            let instance = Instance {
                signal,
                state,
                window,
                ara,
                edits,
            };
            self.plugins.insert(id, instance);
        }
        answer
    }

    /// Makes a request of a loaded plugin that is one call of it, or of its controller while it is
    /// active.
    fn call_plugin(&mut self, name: &str, id: InstanceId, ask: Ask<'_>) -> Result<Answer, Error> {
        let instance = self.plugins.get_mut(&id).ok_or_else(|| closed(name))?;
        match (&mut instance.state, ask) {
            // An inactive plugin has no audio thread to be busy on; one that says so is dropped.
            (State::Inactive(_), Ask::Close) => self.close_inactive(name, id),
            (State::Inactive(plugin), Ask::Ports) => plugin.ports().map(Answer::Ports),
            (State::Inactive(plugin), Ask::Params) => plugin.params().map(Answer::Params),
            (State::Inactive(plugin), Ask::Value { id }) => plugin.value(id).map(Answer::Value),
            (State::Inactive(plugin), Ask::ValueToText { id, value }) => {
                plugin.value_to_text(id, value).map(Answer::Text)
            }
            (State::Inactive(plugin), Ask::TextToValue { id, text }) => {
                plugin.text_to_value(id, &text).map(Answer::Value)
            }
            (State::Inactive(plugin), Ask::ToPlain { id, value }) => {
                plugin.to_plain(id, value).map(Answer::Plain)
            }
            (State::Inactive(plugin), Ask::ToNormalized { id, plain }) => {
                plugin.to_normalized(id, plain).map(Answer::Value)
            }
            (State::Inactive(plugin), Ask::Save(purpose)) => {
                plugin.save(purpose).map(|state| Answer::Saved {
                    state,
                    turns: Vec::new(),
                })
            }
            (State::Inactive(plugin), Ask::Restore(state, purpose, _)) => plugin
                .restore(&state, purpose)
                .map(|refused| Answer::Replaced { refused }),
            (State::Inactive(plugin), Ask::SetTrack(track)) => {
                plugin.set_track(&track).map(|()| Answer::Done)
            }
            (State::Active(active), Ask::SetTrack(track)) => active
                .controller()?
                .set_track(&track)
                .map(|()| Answer::Done),
            (State::Active(active), Ask::SetBypass(bypass)) => active
                .controller()?
                .set_bypass(bypass)
                .map(|()| Answer::Done),
            (State::Active(active), Ask::IsBypassed) => {
                active.controller()?.is_bypassed().map(Answer::Bypassed)
            }
            (State::Inactive(plugin), Ask::MenuItems { param }) => {
                plugin.menu_items(param).map(Answer::MenuItems)
            }
            (State::Active(active), Ask::MenuItems { param }) => active
                .controller()?
                .menu_items(param)
                .map(Answer::MenuItems),
            (State::Inactive(plugin), Ask::PortConfigs) => {
                plugin.port_configs().map(Answer::PortConfigs)
            }
            (State::Inactive(plugin), Ask::CurrentPortConfig) => {
                plugin.current_port_config().map(Answer::CurrentPortConfig)
            }
            (State::Inactive(plugin), Ask::SelectPortConfig(config)) => {
                plugin.select_port_config(config).map(|()| Answer::Done)
            }
            (State::Inactive(plugin), Ask::CompatibleParam { replaced, param }) => plugin
                .compatible_param(&replaced, param)
                .map(Answer::CompatibleParam),
            (State::Inactive(plugin), Ask::NoteNames) => plugin.note_names().map(Answer::NoteNames),
            (State::Active(active), Ask::NoteNames) => {
                active.controller()?.note_names().map(Answer::NoteNames)
            }
            (State::Inactive(plugin), Ask::Programs) => plugin.programs().map(Answer::Programs),
            (State::Active(active), Ask::Programs) => {
                active.controller()?.programs().map(Answer::Programs)
            }
            (State::Inactive(plugin), Ask::ControlPages) => {
                plugin.control_pages().map(Answer::ControlPages)
            }
            (State::Active(active), Ask::ControlPages) => active
                .controller()?
                .control_pages()
                .map(Answer::ControlPages),
            (
                State::Active(active),
                Ask::ShowAutomation {
                    param,
                    state,
                    color,
                },
            ) => active
                .controller()?
                .show_automation(param, state, color)
                .map(|()| Answer::Done),
            (State::Active(active), Ask::ShowMapping { param, mapping }) => active
                .controller()?
                .show_mapping(param, mapping.as_deref())
                .map(|()| Answer::Done),
            (State::Inactive(plugin), Ask::LoadPreset { location, key, .. }) => plugin
                .load_preset(location.into_owned(), key.as_deref())
                .map(|()| Answer::Done),
            (
                State::Active(active),
                Ask::LoadPreset {
                    location,
                    key,
                    turn,
                },
            ) => active
                .controller()?
                .load_preset_at(location.into_owned(), key.as_deref(), turn)
                .map(|()| Answer::Replaced {
                    refused: Vec::new(),
                }),
            (State::Active(active), Ask::Params) => {
                active.controller()?.params().map(Answer::Params)
            }
            (State::Active(active), Ask::Value { id }) => {
                active.controller()?.value(id).map(Answer::Value)
            }
            (State::Active(active), Ask::ValueToText { id, value }) => active
                .controller()?
                .value_to_text(id, value)
                .map(Answer::Text),
            (State::Active(active), Ask::TextToValue { id, text }) => active
                .controller()?
                .text_to_value(id, &text)
                .map(Answer::Value),
            (State::Active(active), Ask::ToPlain { id, value }) => {
                active.controller()?.to_plain(id, value).map(Answer::Plain)
            }
            (State::Active(active), Ask::ToNormalized { id, plain }) => active
                .controller()?
                .to_normalized(id, plain)
                .map(Answer::Value),
            (State::Active(active), Ask::Save(purpose)) => {
                let controller = active.controller()?;
                // Before the state is read: what the table has now is in it, or among its pending.
                let turns = controller.table_turns();
                controller
                    .save(purpose)
                    .map(|state| Answer::Saved { state, turns })
            }
            (State::Active(active), Ask::Restore(state, purpose, turn)) => {
                // Sets the values of `State::pending` too, as acts newer than `turn`.
                let refused = active.controller()?.restore_at(&state, purpose, turn)?;
                Ok(Answer::Replaced { refused })
            }
            _ => Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{name}: not a call of the plugin's state"),
            )),
        }
    }

    fn close_inactive(&mut self, name: &str, id: InstanceId) -> Result<Answer, Error> {
        match self.plugins.remove(&id) {
            // The bind goes after the plugin, as ARA has a host end them.
            Some(Instance {
                state: State::Inactive(plugin),
                ara: _bind,
                ..
            }) => plugin
                .close()
                .map(Answer::Closed)
                .map_err(|failed| failed.into_parts().1),
            _ => Err(closed(name)),
        }
    }
}

fn closed(name: &str) -> Error {
    Error::new(ErrorKind::Gone, format!("{name}: the plugin is closed"))
}

/// What a load names: a file, a plugin's id or both.
fn source(file: Option<OsString>, id: Option<PluginId>) -> Result<PluginSource, Error> {
    match (file.map(PluginSource::new), id) {
        (Some(source), Some(id)) => Ok(source.with_id(id)),
        (Some(source), None) => Ok(source),
        (None, Some(id)) => Ok(PluginSource::from(id)),
        (None, None) => Err(Error::new(
            ErrorKind::Malformed,
            "load: neither a file nor an id",
        )),
    }
}
