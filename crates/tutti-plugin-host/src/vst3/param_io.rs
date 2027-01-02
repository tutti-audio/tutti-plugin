//! VST 3 parameter values. VST 3 speaks normalized values and keeps the plain domain and the text
//! to itself, so every conversion is the edit controller's. A value set is told to the controller
//! at the call, and the processor gives it to the plugin as a point at offset 0, with the pushed
//! changes in the same queues.
//!
//! The controller does not hear from the processor, so the host tells it what each block gave the
//! plugin and what the plugin wrote: the processor writes the latest value of each parameter that
//! changed to a slot, and the main thread reads the slots at each take of the notices.

use crate::vst3::automation::Automation;
use crate::vst3::control_pages;
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tutti_plugin_db::non_blank;
use tutti_plugin_types::rgb::RGBA8;

use tutti_events::Timed;
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{
    AutomationState, Closed, ControlPage, ControllerCounts, EditKind, Error, ErrorKind, EventPort,
    Failed, MenuAction, MenuItem, NoteName, Notice, ParamAccepts, ParamFlags, ParamId, ParamInfo,
    PresetLocation, ProgramList, Setup, State, StatePurpose, TrackInfo,
};
use tutti_rt_seqlock::{SeqSlotsReader, SeqSlotsWriter, seq_slots};
use tutti_units::{Normalized, OutOfRange, Samples, Tail};
use tutti_vst3::{
    Active, Inactive, Main as MainState, OutChanges, ParamQueue, Plugin, PluginParams,
};

use crate::controller::{ControllerBinding, ValueDelivery, ValueReading};
use crate::editor::EditorBinding;
use crate::edits::Edits;
use crate::input::{BlockInput, ValueChange};
use crate::menu::Menus;
use crate::notices::PendingNotices;
use crate::open_gestures::HeldFlags;
use crate::param_receiver::ParamReceiver;
use crate::param_sender::{self, Param, ParamSender};
use crate::run_loop::RunLoopBinding;
use crate::vst3::edits;
use crate::vst3::error_map;
use crate::vst3::events_in::ParamQueues;
use crate::vst3::menu;
use crate::vst3::midi_mapping::Mapping;
use crate::vst3::note_names;
use crate::vst3::notices::raised;
use crate::vst3::params::{flags, listed, units};
use crate::vst3::presets;
use crate::vst3::programs;
use crate::vst3::state;
use crate::vst3::track;
use tutti_plugin_types::Deactivated;

/// The parameters whose changes one block carries, which `Capacity` has no field for.
pub(crate) const PARAM_QUEUES: usize = 128;

/// The main thread's half of a VST 3 activation.
pub(crate) struct Vst3ControllerBinding {
    pub(crate) plugin: Plugin<Active>,
    /// In slot order.
    ids: Box<[ParamId]>,
    /// The tail at activation or at the last take.
    tail: Tail,
    mapping: Mapping,
    /// The event inputs, which only an inactive plugin lists.
    event_inputs: Box<[EventPort]>,
    /// Whether a gesture is open on each parameter, in slot order, as of the last read of the
    /// edits.
    gestures: HeldFlags,
    /// What the blocks did to the parameters, which the controller is to be told.
    changed: SeqSlotsReader<Change>,
    automation: Automation,
}

/// One slot of what the blocks did to a parameter: the bits of its value, the turn of the act that
/// gave it, and 1 when the plugin wrote the value rather than being given it.
type Change = [u64; 3];

/// The audio thread's half of the values.
pub(crate) struct ProcessorParams {
    receiver: ParamReceiver,
    /// In slot order.
    params: Box<[ParamId]>,
    /// The value each parameter has at the start of the next block, as far as the processor has
    /// heard: what the controller said at activation, then what each block gave the plugin and what
    /// the plugin wrote.
    last: Box<[Option<Normalized>]>,
    queues: ParamQueues,
    /// The turn of the value each parameter's queue ends with in the block that runs.
    acts: Box<[u64]>,
    gestures: Arc<[AtomicBool]>,
    changed: SeqSlotsWriter<Change>,
    /// `changed` was written since [`take_told`](Self::take_told).
    told: bool,
}

/// The parameters of an activation, read before the plugin is activated.
pub(crate) struct Table(Box<[Param]>);

/// The parameters the controller declares. One that cannot be read is left out, as its item in the
/// listing says why.
pub(crate) fn table(plugin: &mut Plugin<Inactive>) -> Table {
    let Some(view) = plugin.params() else {
        return Table(Box::default());
    };
    let params = view
        .iter()
        .filter_map(Result::ok)
        .map(|declared| Param {
            id: declared.id,
            flags: flags(declared.flags),
        })
        .collect();
    Table(param_sender::slot_order(params, |p: &Param| p.id))
}

impl Table {
    /// What a push needs of the parameters, in slot order.
    pub(crate) fn slots(&self) -> Box<[ParamAccepts]> {
        self.0
            .iter()
            .map(|p| ParamAccepts::new(p.id, p.flags))
            .collect()
    }

    /// The parameters' ids, in slot order.
    pub(crate) fn ids(&self) -> Box<[ParamId]> {
        self.0.iter().map(|p| p.id).collect()
    }

    /// The two halves of the activated plugin's values.
    pub(crate) fn split(
        self,
        mut plugin: Plugin<Active>,
        setup: &Setup,
        tail: Tail,
        mapping: Mapping,
        event_inputs: &[EventPort],
    ) -> (Vst3ControllerBinding, ParamSender, ProcessorParams) {
        let ids = self.ids();
        // A value the controller does not give, or one that is none, is not known.
        let last = match plugin.params() {
            Some(view) => ids.iter().map(|&id| view.value(id).ok()).collect(),
            None => vec![None; ids.len()].into_boxed_slice(),
        };
        let items = usize::try_from(setup.capacity.param_changes.get()).unwrap_or(usize::MAX);
        let (sender, receiver) = param_sender::channel(self.0);
        let (held, gestures) = HeldFlags::new(ids.len());
        let (changed_writer, changed) = seq_slots(ids.len());
        let audio = ProcessorParams {
            told: false,
            changed: changed_writer,
            acts: vec![0; ids.len()].into_boxed_slice(),
            gestures,
            receiver,
            params: ids.clone(),
            last,
            queues: ParamQueues::new(ids.len(), PARAM_QUEUES.min(ids.len()), items),
        };
        let main = Vst3ControllerBinding {
            plugin,
            ids,
            tail,
            mapping,
            event_inputs: event_inputs.into(),
            gestures: held,
            changed,
            automation: Automation::default(),
        };
        (main, sender, audio)
    }
}

impl ProcessorParams {
    /// Adds the queues of one block to `list`, which is empty, and returns how many waiting values
    /// they stand for: give that count to [`delivered`](Self::delivered) once the plugin has taken
    /// the block. `list` has room for [`PARAM_QUEUES`].
    ///
    /// The pushed changes have their queues first; the waiting values take the room they leave.
    pub(crate) fn block<'a>(
        &'a mut self,
        input: &BlockInput,
        list: &mut Vec<ParamQueue<'a>>,
    ) -> usize {
        self.queued(
            list,
            input.params.changes(),
            input.params.value_room(),
            input.params.changed_len(),
            |slot| input.params.is_changed(slot),
        )
    }

    /// The queues of a flush, the first `room` waiting values, as [`block`](Self::block) gives
    /// them.
    pub(crate) fn flush<'a>(&'a mut self, room: usize, list: &mut Vec<ParamQueue<'a>>) -> usize {
        self.queued(list, &[], room, 0, |_| false)
    }

    /// The queues of the `pushed` changes, which change `changed` parameters, those `changes`
    /// names, and of the first `room` waiting values.
    fn queued<'a>(
        &'a mut self,
        list: &mut Vec<ParamQueue<'a>>,
        pushed: &[Timed<ValueChange>],
        room: usize,
        changed: usize,
        changes: impl Fn(usize) -> bool,
    ) -> usize {
        let last = &mut self.last;
        // What the controller says a parameter has, when it changed it: the value the next change starts from.
        self.receiver.sweep(|slot, value| last[slot] = Some(value));
        self.queues.clear();
        let (mut count, mut queues) = (0, changed);
        for (slot, _) in self.receiver.waiting(room) {
            if !changes(slot) {
                if queues == PARAM_QUEUES {
                    break;
                }
                queues += 1;
            }
            self.queues.count(slot);
            count += 1;
        }
        for change in pushed {
            self.queues.count(change.value.slot);
        }
        self.queues.place();
        for (slot, value) in self.receiver.waiting(count) {
            self.queues
                .step(slot, Samples::ZERO, value, self.last[slot]);
        }
        for change in pushed {
            let (slot, value) = (change.value.slot, change.value.value);
            self.queues
                .step(slot, change.offset, value, self.last[slot]);
        }
        // There are no more queues than `PARAM_QUEUES`, so this does not grow the list.
        list.extend(self.queues.with_ids(&self.params));
        count
    }

    /// Takes `turn_table` as the table, which a server shares with its client.
    pub(crate) fn share(&mut self, turn_table: &TurnTable) {
        self.receiver.share(turn_table);
    }

    /// Takes a value given on the audio side, over what the carrier has brought by now.
    pub(crate) fn put(&mut self, slot: usize, value: Normalized, turn: u64) {
        let last = &mut self.last;
        self.receiver.sweep(|slot, value| last[slot] = Some(value));
        self.receiver.put(slot, value, turn);
    }

    /// Every value set that the plugin has not taken, in id order.
    pub(crate) fn untaken_values(&mut self) -> Vec<(ParamId, Normalized)> {
        let last = &mut self.last;
        self.receiver.sweep(|slot, value| last[slot] = Some(value));
        self.receiver
            .untaken()
            .map(|(slot, value)| (self.params[slot], value))
            .collect()
    }

    /// Whether a value set waits for the plugin, one set since the last block included.
    pub(crate) fn has_pending_values(&mut self) -> bool {
        let last = &mut self.last;
        self.receiver.sweep(|slot, value| last[slot] = Some(value));
        self.receiver.any_waiting()
    }

    /// The plugin took the block: its parameters have the last values they were given.
    pub(crate) fn delivered(&mut self, count: usize, pushed: &[Timed<ValueChange>], turn: u64) {
        for (slot, _) in self.receiver.waiting(count) {
            self.acts[slot] = self.receiver.turn_waiting(slot);
        }
        for change in pushed {
            self.acts[change.value.slot] = turn;
        }
        self.receiver
            .delivered(count, pushed.iter().map(|change| change.value.slot), turn);
        for (slot, points) in self.queues.iter() {
            if let Some(point) = points.last() {
                self.last[slot] = Some(point.value);
                // A value still waiting is newer than this one, and the block that gives it records it.
                if !self.receiver.is_waiting(slot) {
                    self.changed
                        .write(slot, change(point.value, self.acts[slot], false));
                    self.told = true;
                }
            }
        }
    }

    /// Whether blocks and flushes since the last call left values the controller is to be told.
    pub(crate) fn take_told(&mut self) -> bool {
        std::mem::take(&mut self.told)
    }

    /// Whether a gesture was open on the parameter `id` when the edits were last read.
    pub(crate) fn in_gesture(&self, id: ParamId) -> bool {
        self.params
            .binary_search(&id)
            .is_ok_and(|slot| self.gestures[slot].load(Ordering::Acquire))
    }

    /// Whether the plugin declared a parameter `id`.
    pub(crate) fn declares(&self, id: ParamId) -> bool {
        self.params.binary_search(&id).is_ok()
    }

    /// The values the plugin wrote in the block, which are what its parameters have now.
    pub(crate) fn follow(&mut self, changes: &OutChanges) {
        for (id, points) in changes {
            if let (Ok(slot), Some(point)) = (self.params.binary_search(&id), points.last()) {
                self.last[slot] = Some(point.value);
                // The plugin has a value of its own, newer than what it was given.
                let turn = self.receiver.plugin_wrote(slot);
                if !self.receiver.is_waiting(slot) {
                    self.changed.write(slot, change(point.value, turn, true));
                    self.told = true;
                }
            }
        }
    }
}

fn change(value: Normalized, turn: u64, written: bool) -> Change {
    [value.get().to_bits(), turn, u64::from(written)]
}

/// Tells the controller that the parameter `id` has `value`. With `by_host`, for a change the host
/// made to a parameter that is neither automatable, read-only nor hidden, the header has it between
/// `beginEditFromHost` and `endEditFromHost`, when the controller has that interface.
fn tell(
    view: &mut PluginParams<'_, Active>,
    id: ParamId,
    flags: ParamFlags,
    value: Normalized,
    by_host: bool,
) -> Result<(), tutti_vst3::Error> {
    let plain = ParamFlags::AUTOMATABLE | ParamFlags::READ_ONLY | ParamFlags::HIDDEN;
    let bracket = by_host
        && !flags.intersects(plain)
        && match view.begin_edit(id) {
            Ok(()) => true,
            Err(e) if e.kind() == tutti_vst3::ErrorKind::Unsupported => false,
            Err(e) => return Err(e),
        };
    let told = view.set_value(id, value);
    if bracket && let Err(error) = view.end_edit(id) {
        // The value was set or refused already; no app can act on a refused end of an edit.
        tracing::debug!(%error, "the controller refused to end a host's edit");
    }
    told
}

fn view<'a, S: MainState>(
    plugin: &'a mut Plugin<S>,
    call: &str,
) -> Result<PluginParams<'a, S>, Error> {
    plugin.params().ok_or_else(|| {
        Error::new(
            ErrorKind::Unsupported,
            format!("{call}: the plugin has no edit controller"),
        )
    })
}

/// Refuses a parameter the edit controller of a plugin that is not active does not list.
pub(super) fn declared(
    plugin: &mut Plugin<Inactive>,
    call: &str,
    id: ParamId,
) -> Result<(), Error> {
    let view = view(plugin, call)?;
    if view.iter().flatten().any(|param| param.id == id) {
        Ok(())
    } else {
        Err(param_sender::not_found(call, id))
    }
}

/// The edit controller's value of `id`.
pub(super) fn reading<S: MainState>(
    plugin: &mut Plugin<S>,
    id: ParamId,
) -> Result<ValueReading, Error> {
    match view(plugin, "value")?.value(id) {
        Ok(value) => Ok(ValueReading {
            value,
            clamped: false,
        }),
        // The number the binding refused is the error's source.
        Err(error) => match std::error::Error::source(&error)
            .and_then(|e| e.downcast_ref::<OutOfRange<Normalized>>())
        {
            Some(out) => Ok(ValueReading {
                value: Normalized::clamped(out.0),
                clamped: true,
            }),
            None => Err(refused("value", id, error)),
        },
    }
}

pub(super) fn to_plain<S: MainState>(
    plugin: &mut Plugin<S>,
    id: ParamId,
    value: Normalized,
) -> Result<f64, Error> {
    let view = view(plugin, "to_plain")?;
    let plain = view
        .to_plain(id, value)
        .map_err(|e| refused("to_plain", id, e))?;
    // The ends the controller answers for 0 and 1, in either order.
    let range = view
        .plain_range(id)
        .map_err(|e| refused("to_plain", id, e))?;
    if range.contains(&plain) {
        Ok(plain)
    } else {
        Err(Error::new(
            ErrorKind::Malformed,
            format!(
                "to_plain: parameter {}: the controller answered {plain}, outside its range {range:?}",
                id.get()
            ),
        ))
    }
}

pub(super) fn to_normalized<S: MainState>(
    plugin: &mut Plugin<S>,
    id: ParamId,
    plain: f64,
) -> Result<Normalized, Error> {
    view(plugin, "to_normalized")?
        .to_normalized(id, plain)
        .map_err(|e| refused("to_normalized", id, e))
}

pub(super) fn value_to_text<S: MainState>(
    plugin: &mut Plugin<S>,
    id: ParamId,
    value: Normalized,
) -> Result<String, Error> {
    view(plugin, "value_to_text")?
        .value_to_text(id, value)
        .map_err(|e| refused("value_to_text", id, e))
}

pub(super) fn text_to_value<S: MainState>(
    plugin: &mut Plugin<S>,
    id: ParamId,
    text: &str,
) -> Result<Normalized, Error> {
    view(plugin, "text_to_value")?
        .text_to_value(id, text)
        .map_err(|e| refused("text_to_value", id, e))
}

/// The binding's `error` for `call` on the parameter `id`.
fn refused(call: &str, id: ParamId, error: tutti_vst3::Error) -> Error {
    error_map::vst3(format!("{call}: parameter {}", id.get()), error)
}

impl ControllerBinding for Vst3ControllerBinding {
    /// A plugin that refuses `setActive(false)` is deactivated all the same, and its refusal is
    /// beside the plugin.
    fn deactivate(
        self: Box<Self>,
    ) -> Result<Deactivated<crate::format::Loaded>, Failed<Box<dyn ControllerBinding>>> {
        let Vst3ControllerBinding {
            plugin,
            ids,
            tail,
            mapping,
            event_inputs,
            gestures,
            changed,
            automation,
        } = *self;
        match plugin.deactivate() {
            Ok(deactivated) => {
                let mut answer = Deactivated::new(crate::format::Loaded::Vst3(
                    deactivated.plugin.into_inactive(),
                ));
                answer.stop_error = deactivated
                    .refused
                    .map(|e| error_map::vst3("deactivate: the plugin refused setActive(false)", e));
                Ok(answer)
            }
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(Vst3ControllerBinding {
                        plugin,
                        ids,
                        tail,
                        mapping,
                        event_inputs,
                        gestures,
                        changed,
                        automation,
                    }),
                    error_map::vst3("deactivate: the plugin was not deactivated", error),
                ))
            }
        }
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        let Vst3ControllerBinding {
            plugin,
            ids,
            tail,
            mapping,
            event_inputs,
            gestures,
            changed,
            automation,
        } = *self;
        match plugin.close() {
            Ok(closed) => Ok(crate::vst3::closed_answer(closed)),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(Vst3ControllerBinding {
                        plugin,
                        ids,
                        tail,
                        mapping,
                        event_inputs,
                        gestures,
                        changed,
                        automation,
                    }),
                    error_map::vst3("close: the plugin was not closed", error),
                ))
            }
        }
    }

    fn plugin(&mut self) -> &mut dyn Any {
        &mut self.plugin
    }

    fn name(&self) -> &str {
        &self.plugin.class_info().name
    }

    fn vendor(&self) -> Option<&str> {
        non_blank(self.plugin.class_info().vendor.as_str())
    }

    fn version(&self) -> Option<&str> {
        non_blank(self.plugin.class_info().version.as_str())
    }

    fn editor(&mut self) -> &mut dyn EditorBinding {
        &mut self.plugin
    }

    fn run_loop(&mut self) -> &mut dyn RunLoopBinding {
        &mut self.plugin
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        note_names::note_names(&mut self.plugin, &self.event_inputs)
    }

    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        programs::programs(&mut self.plugin)
    }

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        control_pages::control_pages(&mut self.plugin)
    }

    fn show_automation(
        &mut self,
        id: ParamId,
        state: AutomationState,
        _: Option<RGBA8>,
    ) -> Result<(), Error> {
        self.automation.show(&mut self.plugin, id, state)
    }

    fn load_preset(&mut self, _: &PresetLocation, _: Option<&str>) -> Result<(), Error> {
        Err(presets::unsupported())
    }

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        track::set(&mut self.plugin, track)
    }

    /// VST 3 has no way to ask a plugin for its items.
    fn menu_items(&mut self, _: Option<ParamId>, _: u64) -> Result<Vec<MenuItem>, Error> {
        Ok(Vec::new())
    }

    fn run_menu_item(&mut self, action: MenuAction, _: &Menus) -> Result<(), Error> {
        menu::run(&mut self.plugin, action)
    }

    fn save_state(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        state::save(&mut self.plugin, purpose)
    }

    fn check_state(&mut self, state: &State) -> Result<(), Error> {
        state::check(&mut self.plugin, state)
    }

    fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error> {
        state::load(&mut self.plugin, state, purpose)
    }

    fn take_raised(&mut self) -> PendingNotices {
        let notices = self.plugin.take_notices();
        self.mapping.follow(&mut self.plugin, notices.restart);
        let mut raised = raised(notices);
        let tail = self.plugin.tail();
        raised.tail = tail != self.tail;
        self.tail = tail;
        raised
    }

    fn end_gestures(&mut self, ids: &[ParamId]) {
        for id in ids {
            if let Ok(slot) = self.ids.binary_search(id) {
                self.gestures.set(slot, false);
            }
        }
    }

    fn take_edits(&mut self) -> Edits {
        let edits = edits::take(&mut self.plugin);
        for notice in &edits.notices {
            let &Notice::Edit { id, kind } = notice else {
                continue;
            };
            if let (Ok(slot), EditKind::Begin | EditKind::End) = (self.ids.binary_search(&id), kind)
            {
                self.gestures.set(slot, kind == EditKind::Begin);
            }
        }
        edits
    }

    fn separate_controller(&self) -> bool {
        true
    }

    fn tail(&mut self) -> Tail {
        self.tail
    }

    fn counts(&self) -> ControllerCounts {
        let counts = self.plugin.counts();
        let mut answer = ControllerCounts::default();
        answer.wrong_thread_calls = counts.wrong_thread_calls;
        answer.panics = counts.panics;
        answer.busy_calls = counts.busy_calls;
        answer.notices_lost = counts.host_events_lost;
        answer
    }

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>> {
        let units = units(self.plugin.units());
        listed(self.plugin.params(), &units)
    }

    /// Tells the controller. A read-only or hidden parameter is refused before this call.
    fn send(
        &mut self,
        slot: usize,
        param: Param,
        value: Normalized,
    ) -> Result<ValueDelivery, Error> {
        let id = self.ids[slot];
        let mut view = view(&mut self.plugin, "set")?;
        tell(&mut view, id, param.flags, value, true)
            .map(|()| ValueDelivery::WithNextBlock)
            .map_err(|e| refused("set", id, e))
    }

    /// The SDK's own wrapper gives its controller the values a processor writes the same way
    /// (`basewrapper.cpp`). The binding drops the controller's echo.
    fn send_values_to_controller(&mut self, sender: &ParamSender) {
        let ids = &self.ids;
        let Some(mut view) = self.plugin.params() else {
            return;
        };
        self.changed.drain(|slot, [bits, turn, written], _| {
            // A value older than what the controller has is not for it.
            if !sender.is_for_controller(slot, turn) {
                return;
            }
            // The processor stores what a `Normalized` holds, so nothing is changed here.
            let value = Normalized::clamped(f64::from_bits(bits));
            let flags = sender.param(slot).flags;
            if let Err(error) = tell(&mut view, ids[slot], flags, value, written == 0) {
                // A controller that refuses a value shows the one it had, and no app can act on that.
                tracing::debug!(%error, "the controller refused a parameter's value");
            }
        });
    }

    fn reading(&mut self, slot: usize) -> Result<ValueReading, Error> {
        reading(&mut self.plugin, self.ids[slot])
    }

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error> {
        to_plain(&mut self.plugin, self.ids[slot], value)
    }

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error> {
        to_normalized(&mut self.plugin, self.ids[slot], plain)
    }

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error> {
        value_to_text(&mut self.plugin, self.ids[slot], value)
    }

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error> {
        text_to_value(&mut self.plugin, self.ids[slot], text)
    }
}
