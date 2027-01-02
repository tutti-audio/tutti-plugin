//! An active Audio Unit's two halves: the main thread's calls, and the parameter values of a block.
//!
//! A value the main thread sets goes to the unit at once, the way Apple's headers have a host do
//! it. A value set on the audio thread goes with a block, as the unit takes a scheduled value only
//! when it renders.

use crate::au::control_pages;
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_au::tutti_events::Timed;
use tutti_au::{Active, Event, ParameterAddress, ParameterEvent};
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{
    Closed, ControlPage, ControllerCounts, Deactivated, EditKind, Error, Failed, MenuAction,
    MenuItem, NoteName, Notice, ParamId, ParamInfo, PresetLocation, ProgramList, State,
    StatePurpose, TrackInfo,
};
use tutti_units::{Losses, Normalized, SampleRate, Samples, Tail};

use crate::au::params::{BlockRange, Table};
use crate::au::plugin::unsupported;
use crate::au::{AuPlugin, activate, events_in, notices, presets, state};
use crate::bypass::no_bypass;
use crate::controller::{ControllerBinding, ValueDelivery, ValueReading};
use crate::editor::EditorBinding;
use crate::edits::Edits;
use crate::format::Loaded;
use crate::input::{BlockInput, ValueChange};
use crate::menu::Menus;
use crate::notices::PendingNotices;
use crate::param_receiver::ParamReceiver;
use crate::param_sender::{self, Param, ParamSender};
use crate::run_loop::RunLoopBinding;

pub(crate) struct AuControllerBinding {
    plugin: AuPlugin<Active>,
    table: Table,
    /// The table's ranges as the processor reads them.
    ranges: Arc<[BlockRange]>,
    /// Which parameters the user has in hand, by slot. The processor reads it.
    gestures: Arc<[AtomicBool]>,
    rate: SampleRate,
    /// By slot, the value set on the unit's parameter and not replaced by an edit since, as an
    /// edit would have it. The system can tell the unit's observers of a value the audio brought,
    /// which is the app's own set and no edit.
    given: Box<[Option<Normalized>]>,
}

/// What a block needs of one parameter.
struct BlockParam {
    id: ParamId,
    address: ParameterAddress,
}

pub(crate) struct ProcessorParams {
    receiver: ParamReceiver,
    /// The app set a value outside the audio, and no block has run with it.
    has_unplayed_value: bool,
    params: Box<[BlockParam]>,
    /// By slot, shared with the controller, which follows the unit's.
    ranges: Arc<[BlockRange]>,
    gestures: Arc<[AtomicBool]>,
}

/// What a block's list has.
#[derive(Default)]
pub(crate) struct Listed {
    /// The waiting values, which come first.
    pub(crate) values: usize,
    /// The events that have no packet, or no room.
    pub(crate) events_lost: Losses,
}

/// The two halves of an activation.
pub(crate) fn split(
    plugin: AuPlugin<Active>,
    table: Table,
    rate: SampleRate,
) -> (AuControllerBinding, ParamSender, ProcessorParams) {
    let (sender, receiver) = param_sender::channel(table.listed());
    let gestures: Arc<[AtomicBool]> = table.0.iter().map(|_| AtomicBool::new(false)).collect();
    let params = table.0.iter().map(|p| BlockParam {
        id: p.id,
        address: p.address,
    });
    let ranges: Arc<[BlockRange]> = table.0.iter().map(BlockRange::new).collect();
    let audio = ProcessorParams {
        receiver,
        has_unplayed_value: false,
        params: params.collect(),
        ranges: Arc::clone(&ranges),
        gestures: Arc::clone(&gestures),
    };
    let given = vec![None; table.0.len()].into();
    let main = AuControllerBinding {
        plugin,
        table,
        ranges,
        gestures,
        rate,
        given,
    };
    (main, sender, audio)
}

impl ProcessorParams {
    fn sweep(&mut self) {
        self.has_unplayed_value |= self.receiver.sweep_at_once();
    }

    /// Lists the block's parameter changes and events by offset, a change before an event at the
    /// same one.
    pub(crate) fn block(
        &mut self,
        input: &BlockInput,
        events_in: &mut events_in::Sender,
        list: &mut Vec<Timed<Event>>,
    ) -> Listed {
        self.sweep();
        let mut listed = Listed::default();
        for (slot, value) in self.receiver.waiting(input.params.value_room()) {
            listed.values += 1;
            let (param, range) = (&self.params[slot], &self.ranges[slot]);
            push_value(list, param, range, value, Samples::ZERO);
        }
        let mut changes = input.params.changes().iter().peekable();
        let mut events = input.events().iter().peekable();
        loop {
            let event_at = events.peek().map(|t| t.offset);
            if let Some(change) = changes.next_if(|p| event_at.is_none_or(|at| p.offset <= at)) {
                let slot = change.value.slot;
                let (param, range) = (&self.params[slot], &self.ranges[slot]);
                push_value(list, param, range, change.value.value, change.offset);
            } else if let Some(timed) = events.next() {
                if !events_in.push(list, timed, input) {
                    listed.events_lost += Losses::refused(1);
                }
            } else {
                break;
            }
        }
        listed
    }

    /// Takes `turn_table` as the table, which a server shares with its client.
    pub(crate) fn share(&mut self, turn_table: &TurnTable) {
        self.receiver.share(turn_table);
    }

    pub(crate) fn put(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.sweep();
        self.receiver.put(slot, value, turn);
    }

    pub(crate) fn has_pending_values(&mut self) -> bool {
        self.sweep();
        self.has_unplayed_value || self.receiver.any_waiting()
    }

    pub(crate) fn untaken_values(&mut self) -> Vec<(ParamId, Normalized)> {
        self.sweep();
        self.receiver
            .untaken()
            .map(|(slot, value)| (self.params[slot].id, value))
            .collect()
    }

    /// A block ran, with the first `count` of the waiting values.
    pub(crate) fn delivered(&mut self, count: usize, pushed: &[Timed<ValueChange>], turn: u64) {
        self.has_unplayed_value = false;
        self.receiver
            .delivered(count, pushed.iter().map(|change| change.value.slot), turn);
    }

    pub(crate) fn in_gesture(&self, id: ParamId) -> bool {
        self.params
            .binary_search_by_key(&id, |p| p.id)
            .is_ok_and(|slot| self.gestures[slot].load(Ordering::Acquire))
    }
}

fn push_value(
    list: &mut Vec<Timed<Event>>,
    param: &BlockParam,
    range: &BlockRange,
    value: Normalized,
    offset: Samples,
) {
    // A value is never set, and a change never pushed, for a parameter with no range.
    let Some(range) = range.load() else {
        return;
    };
    let event = ParameterEvent {
        address: param.address,
        value: range.unnormalize(value) as f32,
        ramp: Samples::ZERO,
    };
    if list.len() < list.capacity() {
        list.push(Timed::new(offset, event.into()));
    }
}

impl ControllerBinding for AuControllerBinding {
    fn deactivate(
        self: Box<Self>,
    ) -> Result<Deactivated<Loaded>, Failed<Box<dyn ControllerBinding>>> {
        let plugin = self.plugin.with_unit(|unit| unit.deactivate());
        Ok(Deactivated::new(Loaded::Au(plugin)))
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        Ok(Closed::default())
    }

    fn plugin(&mut self) -> &mut dyn Any {
        &mut self.plugin.unit
    }

    fn name(&self) -> &str {
        &self.plugin.about.name
    }

    fn vendor(&self) -> Option<&str> {
        self.plugin.about.vendor.as_deref()
    }

    fn version(&self) -> Option<&str> {
        self.plugin.about.version.as_deref()
    }

    fn editor(&mut self) -> &mut dyn EditorBinding {
        &mut self.plugin
    }

    fn run_loop(&mut self) -> &mut dyn RunLoopBinding {
        &mut self.plugin
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        Ok(Vec::new())
    }

    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        Ok(Vec::new())
    }

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        Ok(control_pages::control_pages(&self.plugin.unit))
    }

    fn load_preset(&mut self, location: &PresetLocation, key: Option<&str>) -> Result<(), Error> {
        self.given.fill(None);
        presets::load(&mut self.plugin.unit, location, key)
    }

    fn set_bypass(&mut self, bypass: bool) -> Result<(), Error> {
        let unit = &mut self.plugin.unit;
        unit.set_should_bypass_effect(bypass);
        // A unit without the property says nothing, and keeps its answer.
        match unit.should_bypass_effect() == bypass {
            true => Ok(()),
            false => Err(no_bypass("set_bypass")),
        }
    }

    fn is_bypassed(&mut self) -> Result<bool, Error> {
        Ok(self.plugin.unit.should_bypass_effect())
    }

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        self.plugin.set_track(track)
    }

    fn menu_items(&mut self, _: Option<ParamId>, _: u64) -> Result<Vec<MenuItem>, Error> {
        Ok(Vec::new())
    }

    fn run_menu_item(&mut self, _: MenuAction, _: &Menus) -> Result<(), Error> {
        Err(unsupported(
            "run_menu_item: an Audio Unit has no menu items",
        ))
    }

    fn save_state(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        state::save(&self.plugin.unit, purpose)
    }

    fn check_state(&mut self, state: &State) -> Result<(), Error> {
        state::check(state)
    }

    fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error> {
        self.given.fill(None);
        state::load(&mut self.plugin.unit, state, purpose)
    }

    fn take_raised(&mut self) -> PendingNotices {
        let raised = notices::take_raised(&mut self.plugin);
        if raised.info {
            // The unit made new objects for its parameters, and the ones here may be of no use any more.
            self.table.follow(&self.plugin.unit);
            for (shared, param) in self.ranges.iter().zip(&self.table.0) {
                shared.store(param.range);
            }
            self.given.fill(None);
        }
        raised
    }

    fn forget_sent_value(&mut self, slot: usize) {
        self.given[slot] = None;
    }

    fn take_edits(&mut self) -> Edits {
        let mut edits = notices::edits(self.plugin.unit.take_edits(), &self.table);
        edits.notices.retain(|notice| {
            if let Notice::Edit { id, kind } = notice
                && let Ok(slot) = self.table.0.binary_search_by_key(id, |p| p.id)
            {
                match kind {
                    EditKind::Begin => self.gestures[slot].store(true, Ordering::Release),
                    EditKind::End => self.gestures[slot].store(false, Ordering::Release),
                    EditKind::Value(value) => {
                        // An echo: outside a gesture, and of what the parameter was last given.
                        if !self.gestures[slot].load(Ordering::Acquire)
                            && self.given[slot] == Some(*value)
                        {
                            return false;
                        }
                        self.given[slot] = None;
                        edits.taken.push((*id, *value));
                    }
                }
            }
            true
        });
        edits
    }

    fn tail(&mut self) -> Tail {
        activate::tail(&self.plugin.unit, self.rate)
    }

    fn counts(&self) -> ControllerCounts {
        let mut counts = ControllerCounts::default();
        counts.panics = self.plugin.unit.counts().panics;
        counts
    }

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>> {
        self.plugin.about.defaults.list(&self.plugin.unit)
    }

    fn refusal(&mut self, slot: usize) -> Result<(), Error> {
        self.table.0[slot].range("set").map(drop)
    }

    fn send(&mut self, slot: usize, _: Param, value: Normalized) -> Result<ValueDelivery, Error> {
        let param = &self.table.0[slot];
        param.set(value)?;
        let plain = param.range("set")?.unnormalize(value) as f32;
        self.given[slot] = param.clamped(plain).map(|echo| echo.value);
        Ok(ValueDelivery::Applied)
    }

    fn reading(&mut self, slot: usize) -> Result<ValueReading, Error> {
        self.table.0[slot].reading()
    }

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error> {
        self.table.0[slot].to_plain(value)
    }

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error> {
        self.table.0[slot].to_normalized(plain)
    }

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error> {
        self.table.0[slot].value_to_text(value)
    }

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error> {
        self.table.0[slot].text_to_value(text)
    }
}
