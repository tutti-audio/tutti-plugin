//! CLAP parameter values. CLAP speaks plain values, so the range each parameter declared at
//! activation converts both ways; text is the plugin's (`clap.params`). The processor gives the
//! plugin the values and the pushed changes as `CLAP_EVENT_PARAM_VALUE` events, and the pushed
//! modulations as `CLAP_EVENT_PARAM_MOD` events, each with the cookie the plugin gave, in one list
//! with the block's other events.

use crate::clap::{automation, control_pages};
use std::any::Any;
use tutti_plugin_db::non_blank;
use tutti_plugin_types::rgb::RGBA8;

use tutti_clap::tutti_events::{Events, Timed};
use tutti_clap::{
    Active, Cookie, Event, EventBody, EventCapacity, Inactive, Main as MainState, OutEvents,
    ParamMod, ParamValue, Plugin, PluginParams,
};
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{
    AutomationState, Closed, ControlMapping, ControlPage, ControllerCounts, EditKind, Error,
    ErrorKind, Failed, MenuAction, MenuItem, NoteName, Notice, ParamAccepts, ParamChange,
    ParamFlags, ParamId, ParamInfo, ParamRange, PresetLocation, ProgramList, State, StatePurpose,
    TrackInfo,
};
use tutti_units::{Bipolar, Normalized, Samples, Tail};

use crate::clap::edits::{self, Recorder, Taker};
use crate::clap::error_map;
use crate::clap::events_in;
use crate::clap::menu;
use crate::clap::note_names;
use crate::clap::notices::{take_param_rescan, take_raised};
use crate::clap::params::{flags, listed, steps};
use crate::clap::presets;
use crate::clap::process::FLUSH_FRAMES;
use crate::clap::state;
use crate::clap::track;
use crate::controller::{ControllerBinding, ValueDelivery, ValueReading};
use crate::editor::EditorBinding;
use crate::edits::Edits;
use crate::input::{BlockInput, ValueChange};
use crate::menu::Menus;
use crate::notices::PendingNotices;
use crate::param_receiver::ParamReceiver;
use crate::param_sender::{self, Param, ParamSender};
use crate::run_loop::RunLoopBinding;
use tutti_plugin_types::Deactivated;
use tutti_plugin_types::PushErrorKind;

/// One parameter as it was declared at activation.
#[derive(Clone, Copy)]
pub(super) struct ClapParam {
    id: ParamId,
    flags: ParamFlags,
    /// `None` for a declaration whose range is none.
    range: Option<ParamRange>,
    cookie: Option<Cookie>,
}

/// The main thread's half of a CLAP activation.
pub(crate) struct ClapControllerBinding {
    pub(crate) plugin: Plugin<Active>,
    /// In slot order.
    params: Box<[ClapParam]>,
    edits: Taker,
    /// The gestures ended here since a server last asked, by parameter and number.
    ended: Vec<(ParamId, u32)>,
}

/// The audio thread's half of the values.
pub(crate) struct ProcessorParams {
    receiver: ParamReceiver,
    params: Box<[ClapParam]>,
    /// The gestures in the plugin's output.
    pub(crate) edits: Recorder,
}

/// The parameter `id` of a plugin that is not active, as an activation would read it.
pub(super) fn declared(
    plugin: &mut Plugin<Inactive>,
    call: &str,
    id: ParamId,
) -> Result<ClapParam, Error> {
    let Table(params) = table(plugin);
    let found = params.binary_search_by_key(&id, |p| p.id);
    found
        .map(|at| params[at])
        .map_err(|_| param_sender::not_found(call, id))
}

/// The plugin's `clap.params`, from the view its state gives.
fn view<'a, S: MainState>(
    view: Option<PluginParams<'a, S>>,
    call: &str,
) -> Result<PluginParams<'a, S>, Error> {
    view.ok_or_else(|| {
        Error::new(
            ErrorKind::Unsupported,
            format!("{call}: the plugin has no `clap.params`"),
        )
    })
}

fn range(call: &str, param: &ClapParam) -> Result<ParamRange, Error> {
    param.range.ok_or_else(|| {
        Error::new(
            ErrorKind::Malformed,
            format!(
                "{call}: parameter {} is declared with an invalid range",
                param.id.get()
            ),
        )
    })
}

/// The plugin's own value of `param`.
pub(super) fn reading<S: MainState>(
    params: Option<PluginParams<'_, S>>,
    param: &ClapParam,
) -> Result<ValueReading, Error> {
    let range = range("value", param)?;
    let id = param.id;
    let plain = view(params, "value")?.value(id).map_err(|e| {
        let id = id.get();
        error_map::clap(
            format!("value: the plugin gives no value for parameter {id}"),
            e,
        )
    })?;
    Ok(ValueReading::new(&range, plain))
}

pub(super) fn to_plain(param: &ClapParam, value: Normalized) -> Result<f64, Error> {
    Ok(range("to_plain", param)?.unnormalize(value))
}

pub(super) fn to_normalized(param: &ClapParam, plain: f64) -> Result<Normalized, Error> {
    range("to_normalized", param)?
        .normalize(plain)
        .map_err(|e| {
            Error::new(
                ErrorKind::InvalidInput,
                format!("to_normalized: {plain} is outside the parameter's range"),
            )
            .with_source(e)
        })
}

pub(super) fn value_to_text<S: MainState>(
    params: Option<PluginParams<'_, S>>,
    param: &ClapParam,
    value: Normalized,
) -> Result<String, Error> {
    let plain = range("value_to_text", param)?.unnormalize(value);
    let id = param.id;
    view(params, "value_to_text")?
        .value_to_text(id, plain)
        .map_err(|e| {
            // The binding's error, the source, says what was wrong.
            let reason = format!("value_to_text: parameter {} at {plain}", id.get());
            error_map::clap(reason, e)
        })
}

pub(super) fn text_to_value<S: MainState>(
    params: Option<PluginParams<'_, S>>,
    param: &ClapParam,
    text: &str,
) -> Result<Normalized, Error> {
    let range = range("text_to_value", param)?;
    let plain = view(params, "text_to_value")?
        .text_to_value(param.id, text)
        .map_err(|e| error_map::clap(format!("text_to_value: parameter {}", param.id.get()), e))?;
    range.normalize(plain).map_err(|e| {
        Error::new(
            ErrorKind::Malformed,
            format!("text_to_value: the plugin read {plain}, outside the parameter's range"),
        )
        .with_source(e)
    })
}

/// The most events one flush of an inactive plugin takes; its `try_push` refuses the rest.
const FLUSHED_EVENTS: usize = 1024;

/// What an inactive plugin's user did in its window: the plugin is flushed on the main thread, and
/// every value and gesture it gives is an edit, in the order it gave them. Of values of one
/// parameter with no gesture event between them, the last is kept, as a take of an active plugin
/// keeps it.
pub(super) fn flushed_edits(plugin: &mut Plugin<Inactive>) -> Vec<Notice> {
    let Table(params) = table(plugin);
    let Some(mut view) = plugin.params() else {
        return Vec::new();
    };
    let mut out = OutEvents::with_capacity(EventCapacity::new(FLUSHED_EVENTS, 0));
    let nothing: [Timed<Event<'_>>; 0] = [];
    let input = Events::new(&nothing, FLUSH_FRAMES).expect("no event is in any block");
    if let Err(error) = view.flush(input, &mut out) {
        // It asked for a flush it does not have, or broke the rules of one: it handed nothing over.
        tracing::debug!(%error, "an inactive plugin's flush failed");
    }
    let slot = |id| params.binary_search_by_key(&id, |p| p.id).ok();
    let edits = out.iter().filter_map(|timed| {
        let (id, kind) = match timed.value.body {
            EventBody::ParamGestureBegin(id) => (id, EditKind::Begin),
            EventBody::ParamGestureEnd(id) => (id, EditKind::End),
            EventBody::ParamValue(value) => {
                // A value for one note, or outside the range, is no edit of the parameter.
                if value.address.note_id.is_some() || value.address.key.is_some() {
                    return None;
                }
                let range = params[slot(value.param_id)?].range?;
                (
                    value.param_id,
                    EditKind::Value(range.normalize(value.value).ok()?),
                )
            }
            _ => return None,
        };
        slot(id).map(|_| (id, kind))
    });
    let mut notices: Vec<Notice> = Vec::new();
    for (id, kind) in edits {
        let last = notices.iter_mut().rev().find_map(|notice| match notice {
            Notice::Edit { id: of, kind } if *of == id => Some(kind),
            _ => None,
        });
        match last {
            Some(last @ EditKind::Value(_)) if matches!(kind, EditKind::Value(_)) => *last = kind,
            _ => notices.push(Notice::Edit { id, kind }),
        }
    }
    notices
}

/// The parameters of an activation, read before the plugin is activated.
pub(crate) struct Table(Box<[ClapParam]>);

/// The parameters the plugin declares. One that cannot be read is left out, as its item in the
/// listing says why.
pub(crate) fn table(plugin: &mut Plugin<Inactive>) -> Table {
    let Some(view) = plugin.params() else {
        return Table(Box::default());
    };
    let params = view
        .iter()
        .enumerate()
        .filter_map(|(index, item)| item.ok().map(|declared| (index, declared)))
        .map(|(index, declared)| {
            let range = ParamRange::new(declared.min_value..=declared.max_value)
                .ok()
                .and_then(|range| match steps(index, &declared).ok()? {
                    None => Some(range),
                    Some(steps) => range.with_steps(steps).ok(),
                });
            ClapParam {
                id: declared.id,
                flags: flags(declared.flags),
                range,
                cookie: declared.cookie,
            }
        })
        .collect();
    Table(param_sender::slot_order(params, |p: &ClapParam| p.id))
}

impl Table {
    /// What a push needs of the parameters, in slot order.
    pub(crate) fn slots(&self) -> Box<[ParamAccepts]> {
        self.0
            .iter()
            .map(|p| {
                let mut slot = ParamAccepts::new(p.id, p.flags);
                if p.range.is_none() {
                    slot.refused.get_or_insert(PushErrorKind::InvalidRange);
                }
                slot
            })
            .collect()
    }

    /// The two halves of the activated plugin's values.
    pub(crate) fn split(
        self,
        plugin: Plugin<Active>,
    ) -> (ClapControllerBinding, ParamSender, ProcessorParams) {
        let listed = self
            .0
            .iter()
            .map(|p| Param {
                id: p.id,
                flags: p.flags,
            })
            .collect();
        let (sender, receiver) = param_sender::channel(listed);
        let (taker, recorder) = edits::channel(self.0.len());
        let audio = ProcessorParams {
            receiver,
            params: self.0.clone(),
            edits: recorder,
        };
        (
            ClapControllerBinding {
                plugin,
                params: self.0,
                edits: taker,
                ended: Vec::new(),
            },
            sender,
            audio,
        )
    }
}

impl ProcessorParams {
    /// Fills `list`, which has room for a whole block, with the input of the block `input`, and
    /// answers how many waiting values it stands for: give the count to
    /// [`delivered`](Self::delivered) once the plugin has taken the block.
    ///
    /// The waiting values come first, at offset 0, and then the pushed changes, modulations and
    /// events by offset, in that order at one offset.
    pub(crate) fn block<'a>(
        &mut self,
        input: &'a BlockInput,
        list: &mut Vec<Timed<Event<'a>>>,
    ) -> usize {
        let count = self.waiting(input.params.value_room(), list);
        let mut param_changes = input.params.changes().iter().peekable();
        let mut modulations = input.params.modulations().iter().peekable();
        let mut events = input.events().iter().peekable();
        loop {
            let event_at = events.peek().map(|t| t.offset);
            let modulation_at = modulations.peek().map(|t| t.offset);
            if let Some(change) = param_changes.next_if(|p| {
                [modulation_at, event_at]
                    .into_iter()
                    .flatten()
                    .all(|at| p.offset <= at)
            }) {
                let param = &self.params[change.value.slot];
                push_value(list, param, change.value.value, change.offset);
            } else if let Some(modulation) =
                modulations.next_if(|m| event_at.is_none_or(|at| m.offset <= at))
            {
                let (slot, amount) = modulation.value;
                push_modulation(list, &self.params[slot], amount, modulation.offset);
            } else if let Some(timed) = events.next() {
                if let Some(event) = events_in::event(&timed.value, input) {
                    events_in::push(list, timed.offset, event);
                }
            } else {
                break;
            }
        }
        count
    }

    /// Fills `list` with the input of a flush, the first `room` waiting values, and answers how
    /// many they are, as [`block`](Self::block) does.
    pub(crate) fn flush(&mut self, room: usize, list: &mut Vec<Timed<Event<'_>>>) -> usize {
        self.waiting(room, list)
    }

    /// Empties `list` and gives it the first `room` waiting values, at offset 0; how many they are.
    fn waiting(&mut self, room: usize, list: &mut Vec<Timed<Event<'_>>>) -> usize {
        // A CLAP processor is synced with nothing: the plugin has its own values.
        self.receiver.sweep(|_, _| {});
        list.clear();
        let mut count = 0;
        for (slot, value) in self.receiver.waiting(room) {
            count += 1;
            push_value(list, &self.params[slot], value, Samples::ZERO);
        }
        count
    }

    /// The change a value the plugin wrote is: `None` for a parameter it did not declare, a value
    /// outside the declared range, or a value for one note.
    pub(crate) fn change(&self, value: &ParamValue) -> Option<ParamChange> {
        if value.address.note_id.is_some() || value.address.key.is_some() {
            return None;
        }
        let slot = self.slot(value.param_id)?;
        Some(ParamChange {
            id: value.param_id,
            value: self.params[slot].range?.normalize(value.value).ok()?,
        })
    }

    /// The slot of the parameter `id`, when the plugin declared it.
    pub(crate) fn slot(&self, id: ParamId) -> Option<usize> {
        self.params.binary_search_by_key(&id, |p| p.id).ok()
    }

    /// The plugin wrote a value of the parameter in `slot` itself.
    pub(crate) fn plugin_wrote(&self, slot: usize) {
        self.receiver.plugin_wrote(slot);
    }

    /// Takes `turn_table` as the table, which a server shares with its client.
    pub(crate) fn share(&mut self, turn_table: &TurnTable) {
        self.receiver.share(turn_table);
    }

    /// Takes a value given on the audio side, over what the carrier has brought by now.
    pub(crate) fn put(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.receiver.sweep(|_, _| {});
        self.receiver.put(slot, value, turn);
    }

    pub(crate) fn take_gestures(&mut self, changed: &mut dyn FnMut(ParamId, u32, bool)) {
        let params = &self.params;
        self.edits
            .take_changed(|slot, number, open| changed(params[slot].id, number, open));
    }

    /// Every value set that the plugin has not taken, in id order.
    pub(crate) fn untaken_values(&mut self) -> Vec<(ParamId, Normalized)> {
        self.receiver.sweep(|_, _| {});
        self.receiver
            .untaken()
            .map(|(slot, value)| (self.params[slot].id, value))
            .collect()
    }

    /// Whether a value set waits for the plugin, one set since the last block included.
    pub(crate) fn has_pending_values(&mut self) -> bool {
        self.receiver.sweep(|_, _| {});
        self.receiver.any_waiting()
    }

    pub(crate) fn delivered(&mut self, count: usize, pushed: &[Timed<ValueChange>], turn: u64) {
        self.receiver
            .delivered(count, pushed.iter().map(|change| change.value.slot), turn);
    }
}

/// Appends a value of `param`.
fn push_value(
    list: &mut Vec<Timed<Event<'_>>>,
    param: &ClapParam,
    value: Normalized,
    offset: Samples,
) {
    // A value is never set, and a change never pushed, for a parameter with no range.
    let Some(range) = param.range else {
        return;
    };
    let event = ParamValue::new(param.id, range.unnormalize(value)).with_cookie(param.cookie);
    events_in::push(list, offset, events_in::value(event));
}

/// Appends a modulation of `param`.
fn push_modulation(
    list: &mut Vec<Timed<Event<'_>>>,
    param: &ClapParam,
    amount: Bipolar,
    offset: Samples,
) {
    // A modulation is never pushed for a parameter with no range.
    let Some(range) = param.range else {
        return;
    };
    let plain = amount.get() * (range.end() - range.start());
    let event = ParamMod::new(param.id, plain).with_cookie(param.cookie);
    events_in::push(list, offset, events_in::modulation(event));
}

impl ControllerBinding for ClapControllerBinding {
    /// The layer's own typestate keeps the plugin from being busy.
    fn deactivate(
        self: Box<Self>,
    ) -> Result<Deactivated<crate::format::Loaded>, Failed<Box<dyn ControllerBinding>>> {
        let ClapControllerBinding {
            plugin,
            params,
            edits,
            ended,
        } = *self;
        match plugin.deactivate() {
            Ok(plugin) => Ok(Deactivated::new(crate::format::Loaded::Clap(plugin))),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(ClapControllerBinding {
                        plugin,
                        params,
                        edits,
                        ended,
                    }),
                    error_map::clap("deactivate: the plugin was not deactivated", error),
                ))
            }
        }
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        let ClapControllerBinding {
            plugin,
            params,
            edits,
            ended,
        } = *self;
        match plugin.close() {
            Ok(closed) => Ok(crate::clap::closed_answer(closed)),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(ClapControllerBinding {
                        plugin,
                        params,
                        edits,
                        ended,
                    }),
                    error_map::clap("close: the plugin was not closed", error),
                ))
            }
        }
    }

    fn plugin(&mut self) -> &mut dyn Any {
        &mut self.plugin
    }

    fn name(&self) -> &str {
        &self.plugin.descriptor().name
    }

    fn vendor(&self) -> Option<&str> {
        self.plugin
            .descriptor()
            .vendor
            .as_deref()
            .and_then(non_blank)
    }

    fn version(&self) -> Option<&str> {
        self.plugin
            .descriptor()
            .version
            .as_deref()
            .and_then(non_blank)
    }

    fn editor(&mut self) -> &mut dyn EditorBinding {
        &mut self.plugin
    }

    fn run_loop(&mut self) -> &mut dyn RunLoopBinding {
        &mut self.plugin
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        note_names::note_names(&mut self.plugin)
    }

    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        Ok(Vec::new())
    }

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        control_pages::control_pages(&mut self.plugin)
    }

    fn show_automation(
        &mut self,
        id: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    ) -> Result<(), Error> {
        automation::show_automation(&mut self.plugin, id, state, color)
    }

    fn show_mapping(&mut self, id: ParamId, mapping: Option<&ControlMapping>) -> Result<(), Error> {
        automation::show_mapping(&mut self.plugin, id, mapping)
    }

    fn load_preset(&mut self, location: &PresetLocation, key: Option<&str>) -> Result<(), Error> {
        presets::load(&mut self.plugin, location, key)
    }

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        track::set(&mut self.plugin, track)
    }

    fn menu_items(&mut self, param: Option<ParamId>, number: u64) -> Result<Vec<MenuItem>, Error> {
        menu::items(&mut self.plugin, param, number)
    }

    fn run_menu_item(&mut self, action: MenuAction, menus: &Menus) -> Result<(), Error> {
        menu::run(&mut self.plugin, action, menus)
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
        take_raised(&mut self.plugin)
    }

    fn take_param_rescan(&mut self) -> PendingNotices {
        take_param_rescan(&self.plugin)
    }

    fn end_gestures(&mut self, ids: &[ParamId]) {
        let (params, ended) = (&self.params, &mut self.ended);
        self.edits.end(
            ids.iter()
                .filter_map(|id| params.binary_search_by_key(id, |p| p.id).ok()),
            |slot, number| ended.push((params[slot].id, number)),
        );
    }

    fn take_ended_gestures(&mut self) -> Vec<(ParamId, u32)> {
        std::mem::take(&mut self.ended)
    }

    fn take_edits(&mut self) -> Edits {
        let params = &self.params;
        self.edits.take(|slot| params[slot].id)
    }

    fn on_main_thread(&mut self) {
        self.plugin.on_main_thread();
    }

    fn tail(&mut self) -> Tail {
        self.plugin.tail().map_or(Tail::None, |view| view.get())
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
        listed(self.plugin.params())
    }

    fn refusal(&mut self, slot: usize) -> Result<(), Error> {
        range("set", &self.params[slot]).map(drop)
    }

    /// CLAP hears of a value from the processor alone.
    fn send(&mut self, slot: usize, _: Param, _: Normalized) -> Result<ValueDelivery, Error> {
        range("set", &self.params[slot]).map(|_| ValueDelivery::WithNextBlock)
    }

    fn reading(&mut self, slot: usize) -> Result<ValueReading, Error> {
        reading(self.plugin.params(), &self.params[slot])
    }

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error> {
        to_plain(&self.params[slot], value)
    }

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error> {
        to_normalized(&self.params[slot], plain)
    }

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error> {
        value_to_text(self.plugin.params(), &self.params[slot], value)
    }

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error> {
        text_to_value(self.plugin.params(), &self.params[slot], text)
    }
}
