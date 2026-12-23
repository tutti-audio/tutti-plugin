//! VST 3's pitch names (`ivstunits.h`): a unit names the pitches of a program of its list, and `getUnitByBus` says
//! which channels of the event inputs lead to the unit.
//!
//! Of a list with several programs, the one selected is read: the unit's program change parameter says which.

use tutti_plugin_types::{Error, EventPort, NoteName};
use tutti_vst3::tutti_midi1::channel_voice::NoteNumber;
use tutti_vst3::tutti_units::Normalized;
use tutti_vst3::{
    BusChannel, Direction, ErrorKind, Main, MediaType, ParamFlags, Plugin, PluginUnits, UnitId,
};

use crate::vst3::error_map;

/// The pitch names of one unit.
struct Unit {
    id: UnitId,
    names: Vec<(NoteNumber, String)>,
    /// A channel of an event input leads to it.
    reached: bool,
}

pub(crate) fn note_names<S: Main>(
    plugin: &mut Plugin<S>,
    inputs: &[EventPort],
) -> Result<Vec<NoteName>, Error> {
    let selected = selected(plugin)?;
    let Some(view) = plugin.units() else {
        return Ok(Vec::new());
    };
    let mut units = named(&view, &selected)?;
    let mut all = Vec::new();
    if units.is_empty() {
        return Ok(all);
    }
    for (port, input) in (0u16..).zip(inputs) {
        // A channel count is one of `ChannelCount`'s, which are `u16`.
        for channel in (0..=u16::MAX).take(input.channels.count()) {
            let id = match view.by_bus(
                MediaType::Event,
                Direction::Input,
                u32::from(port),
                BusChannel::new(channel),
            ) {
                Ok(id) => id,
                // The plugin names no unit for the channel.
                Err(e) if matches!(e.kind(), ErrorKind::Refused | ErrorKind::Unsupported) => {
                    continue;
                }
                Err(e) => return Err(failed("a channel's unit", e)),
            };
            if let Some(unit) = units.iter_mut().find(|unit| unit.id == id) {
                unit.reached = true;
                all.extend(unit.names.iter().map(|(key, name)| NoteName {
                    name: name.clone(),
                    port: Some(port),
                    channel: Some(channel),
                    key: Some(*key),
                }));
            }
        }
    }
    // The root unit is the component itself.
    for unit in units {
        if unit.id == UnitId::ROOT && !unit.reached {
            all.extend(unit.names.into_iter().map(|(key, name)| NoteName {
                name,
                port: None,
                channel: None,
                key: Some(key),
            }));
        }
    }
    Ok(all)
}

/// The program each program change parameter has selected, by its unit, as the controller has it.
fn selected<S: Main>(plugin: &mut Plugin<S>) -> Result<Vec<(UnitId, u32)>, Error> {
    let mut all = Vec::new();
    let Some(params) = plugin.params() else {
        return Ok(all);
    };
    // A parameter the controller cannot describe is one it cannot be asked about.
    for info in params.iter().filter_map(Result::ok) {
        if !info.flags.contains(ParamFlags::IS_PROGRAM_CHANGE) {
            continue;
        }
        let Some(unit) = info.unit else {
            continue;
        };
        let value = params
            .value(info.id)
            .map_err(|e| failed("a program change parameter's value", e))?;
        if let Some(value) = Normalized::new(value) {
            all.push((unit, info.step(value)));
        }
    }
    Ok(all)
}

/// The units that name pitches, each with those of its one program or of the one `selected` for it.
fn named<S: Main>(
    view: &PluginUnits<'_, S>,
    selected: &[(UnitId, u32)],
) -> Result<Vec<Unit>, Error> {
    let mut all = Vec::new();
    for unit in view.units() {
        let unit = unit.map_err(|e| failed("a unit", e))?;
        let Some(list) = unit.program_list else {
            continue;
        };
        let info = view
            .program_list(list)
            .map_err(|e| failed("a unit's program list", e))?;
        let program = match info.program_count {
            1 => Some(0),
            count => selected
                .iter()
                .find(|&&(id, program)| id == unit.id && program < count)
                .map(|&(_, program)| program),
        };
        let Some(program) = program else {
            continue;
        };
        if !view
            .has_pitch_names(list, program)
            .map_err(|e| failed("a program's pitch names", e))?
        {
            continue;
        }
        let mut names = Vec::new();
        for key in (0..128).filter_map(NoteNumber::new) {
            match view.pitch_name(list, program, key) {
                Ok(name) => names.push((key, name)),
                // The pitch has no name.
                Err(e) if e.kind() == ErrorKind::Refused => {}
                Err(e) => return Err(failed("a pitch name", e)),
            }
        }
        all.push(Unit {
            id: unit.id,
            names,
            reached: false,
        });
    }
    Ok(all)
}

fn failed(what: &str, error: tutti_vst3::Error) -> Error {
    error_map::vst3(format!("note_names: {what} could not be read"), error)
}
