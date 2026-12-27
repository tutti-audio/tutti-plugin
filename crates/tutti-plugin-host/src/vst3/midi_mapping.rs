//! VST 3's MIDI controller mapping (`IMidiMapping`, `IMidiMapping2`): the parameter each controller
//! of an event input bus changes. VST 3 has no event for a control change, a channel pressure or a
//! pitch bend: the host gives the plugin a change of the parameter the plugin names for it
//! (`ivsteditcontroller.h`).
//!
//! The calls are the edit controller's (`[UI-thread & Connected]`), so the mapping is read on the
//! main thread: at activation, and again when the plugin says it changed
//! (`kMidiCCAssignmentChanged`). A plugin with `IMidiMapping2` is asked for its list of MIDI 1.0
//! assignments; one with `IMidiMapping` alone is asked each controller of each channel.

use tutti_midi1::MidiChannel;
use tutti_plugin_types::{EventPort, ParamId};
use tutti_vst3::{
    BusChannel, CtrlNumber, Direction, Main, MappingKind, Midi1Assignment, Plugin, RestartFlags,
};

use crate::input::{CHANNEL_PRESSURE, CONTROLLERS, ControllerMap, PITCH_BEND};

// A mapping's controller numbers are the places of a map.
const _: () = {
    assert!(CtrlNumber::COUNT as usize == CONTROLLERS);
    assert!(CtrlNumber::AFTER_TOUCH.get() as usize == CHANNEL_PRESSURE);
    assert!(CtrlNumber::PITCH_BEND.get() as usize == PITCH_BEND);
};

/// The channels of a bus a mapping names: MIDI's sixteen.
const CHANNELS: usize = MidiChannel::MAX.index() + 1;

/// The maps of an activation: one for each event input bus, in order, shared with the audio thread.
pub(crate) struct Mapping {
    maps: Box<[ControllerMap]>,
    /// The parameters a map names, in slot order, which is id order.
    params: Box<[ParamId]>,
}

impl Mapping {
    /// The plugin's mapping of `ports`, its event input buses in order, to `params`, which are in
    /// id order.
    pub(crate) fn new<S: Main>(
        plugin: &mut Plugin<S>,
        ports: &[EventPort],
        params: Box<[ParamId]>,
    ) -> Mapping {
        let maps = ports
            .iter()
            .map(|port| ControllerMap::new(port.channels.count().min(CHANNELS)))
            .collect();
        let mapping = Mapping { maps, params };
        mapping.read(plugin);
        mapping
    }

    /// The map of each bus.
    pub(crate) fn maps(&self) -> &[ControllerMap] {
        &self.maps
    }

    /// Reads the plugin's mapping again when `raised` says it changed. The next message pushed goes
    /// by it.
    pub(crate) fn follow<S: Main>(&self, plugin: &mut Plugin<S>, raised: RestartFlags) {
        if raised.contains(RestartFlags::MIDI_CC_ASSIGNMENT_CHANGED) {
            self.read(plugin);
        }
    }

    fn read<S: Main>(&self, plugin: &mut Plugin<S>) {
        let new: Vec<ControllerMap> = self
            .maps
            .iter()
            .map(|map| ControllerMap::new(map.channels()))
            .collect();
        assignments(plugin, &new, &self.params);
        for (map, new) in self.maps.iter().zip(&new) {
            map.replace(new);
        }
    }
}

/// Puts what the plugin assigns in `maps`, which map nothing yet. What it refuses, or names that it
/// does not have, is no assignment.
fn assignments<S: Main>(plugin: &mut Plugin<S>, maps: &[ControllerMap], params: &[ParamId]) {
    let Some(mapping) = plugin.midi_mapping() else {
        return;
    };
    match mapping.kind() {
        MappingKind::Midi1Legacy => {
            for (bus, map) in (0..).zip(maps) {
                for channel in (0..).take(map.channels()) {
                    for controller in (0..CtrlNumber::COUNT).filter_map(CtrlNumber::new) {
                        // `kResultFalse`, an error here, is the plugin's "no assignment".
                        if let Ok(id) =
                            mapping.assignment(bus, BusChannel::new(channel), controller)
                        {
                            assign(map, params, channel.into(), controller, id);
                        }
                    }
                }
            }
        }
        _ => match mapping.midi1_assignments(Direction::Input) {
            Ok(list) => listed(maps, params, list.filter_map(Result::ok)),
            Err(error) => {
                tracing::debug!(%error, "the plugin's MIDI assignments could not be read");
            }
        },
    }
}

/// Puts each assignment of `list` in the map of its bus.
fn listed(maps: &[ControllerMap], params: &[ParamId], list: impl Iterator<Item = Midi1Assignment>) {
    for one in list {
        let bus = usize::try_from(one.bus).unwrap_or(usize::MAX);
        if let Some(map) = maps.get(bus) {
            let channel = usize::from(one.channel.get());
            assign(map, params, channel, one.controller, one.param);
        }
    }
}

/// Maps `controller` of `channel` to the parameter `id`, when the plugin declared it.
fn assign(
    map: &ControllerMap,
    params: &[ParamId],
    channel: usize,
    controller: CtrlNumber,
    id: ParamId,
) {
    if let Ok(slot) = params.binary_search(&id)
        && let Ok(controller) = usize::try_from(controller.get())
    {
        map.assign(channel, controller, slot);
    }
}

#[cfg(test)]
mod tests {
    use tutti_midi1::MidiChannel;

    use super::*;

    /// An `IMidiMapping2` list: each entry goes to its bus and channel. One for a bus or a channel
    /// the plugin does not have, or for an id it did not declare, is none, and the first of two for
    /// one controller stays.
    #[test]
    fn a_listed_assignment_goes_to_its_bus_and_channel() {
        let params = [10, 20].map(ParamId::new);
        let maps = [ControllerMap::new(16), ControllerMap::new(2)];
        let one = |id, bus, channel, controller| {
            Midi1Assignment::new(
                ParamId::new(id),
                bus,
                MidiChannel::new(channel).unwrap(),
                CtrlNumber::new(controller).unwrap(),
            )
        };
        let list = [
            one(20, 0, 15, 129),
            one(10, 1, 1, 74),
            one(20, 1, 1, 74),
            one(10, 1, 2, 7),
            one(10, 2, 0, 7),
            one(15, 0, 0, 7),
        ];
        listed(&maps, &params, list.into_iter());
        assert_eq!(maps[0].slot(15, 129), Some(1));
        assert_eq!(maps[1].slot(1, 74), Some(0));
        let mapped = |map: &ControllerMap| {
            (0..16)
                .flat_map(|channel| (0..CONTROLLERS).map(move |c| (channel, c)))
                .filter(|&(channel, c)| map.slot(channel, c).is_some())
                .count()
        };
        assert_eq!((mapped(&maps[0]), mapped(&maps[1])), (1, 1));
    }
}
