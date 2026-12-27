//! The buses and MIDI cables of an Audio Unit as ports.

use tutti_au::{Bus, Buses, Inactive, Plugin, State};
use tutti_buffers::ChannelCount;
use tutti_midi1::MidiChannel;
use tutti_plugin_types::{
    AudioPort, Direction, Error, EventPort, Layout, MidiAccepts, PortAccepts, PortRole, Ports,
};

use crate::activate::differing;
use crate::au::error_map;
use crate::input::NotePort;

const MIDI_CHANNELS: ChannelCount = ChannelCount::from_count(MidiChannel::MAX.get() as u16 + 1);

pub(crate) fn ports(unit: &Plugin<Inactive>) -> Result<Ports, Error> {
    Ok(Ports {
        audio_inputs: audio(&unit.input_buses()),
        audio_outputs: audio(&unit.output_buses()),
        event_inputs: (0..event_inputs(unit))
            .map(|cable| event_port(format!("MIDI {}", cable + 1)))
            .collect(),
        event_outputs: unit
            .midi_output_names()
            .into_iter()
            .map(event_port)
            .collect(),
    })
}

/// One port per virtual cable; a unit that takes MIDI has one at least.
fn event_inputs<S: State>(unit: &Plugin<S>) -> usize {
    if unit.takes_midi() {
        unit.virtual_midi_cable_count().max(1)
    } else {
        0
    }
}

fn event_port(name: String) -> EventPort {
    EventPort {
        name,
        channels: MIDI_CHANNELS,
    }
}

fn audio(buses: &Buses<'_, Inactive>) -> Vec<AudioPort> {
    let port = |(index, bus): (usize, Bus<'_, Inactive>)| AudioPort {
        name: bus.name().unwrap_or_default(),
        role: if index == 0 {
            PortRole::Main
        } else {
            PortRole::Aux
        },
        channels: bus.channel_map(),
        // `AUAudioUnitBus.enabled`: "Bus index 0 is enabled by default".
        default_active: index == 0,
    };
    buses.iter().enumerate().map(port).collect()
}

/// What the event inputs of an activation take. Everything goes in as packets, which carry no note
/// id.
pub(crate) fn note_ports(ports: &[EventPort]) -> Box<[NotePort]> {
    let note_port = |port: &EventPort| NotePort {
        accepts: PortAccepts {
            channels: port.channels.count(),
            notes: true,
            chokes: false,
            expressions: true,
            pressure: true,
            midi: MidiAccepts::All,
            sysex: true,
        },
        notes_as_midi: true,
        map: None,
    };
    ports.iter().map(note_port).collect()
}

pub(crate) fn request_layout(
    unit: &Plugin<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    for (direction, index, asked, _) in differing(ports, layout) {
        let buses = match direction {
            Direction::Input => unit.input_buses(),
            Direction::Output => unit.output_buses(),
        };
        // The ports were read from these buses.
        let Some(mut bus) = buses.get(index) else {
            continue;
        };
        bus.set_channel_map(&asked).map_err(|e| {
            error_map::au(
                format!("activate: audio {direction} port {index} did not take {asked:?}"),
                e,
            )
        })?;
    }
    Ok(())
}

/// Switches each bus on or off as `layout` says.
pub(crate) fn enable(unit: &Plugin<Inactive>, layout: &Layout) {
    for (buses, entries) in [
        (unit.input_buses(), layout.inputs()),
        (unit.output_buses(), layout.outputs()),
    ] {
        for (mut bus, entry) in buses.iter().zip(entries) {
            bus.set_enabled(entry.is_some());
        }
    }
}
