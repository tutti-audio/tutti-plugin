//! VST 3's units, their program lists and the program change parameters that choose from them (`ivstunits.h`), and the
//! programs a host can choose.

use tutti_plugin_types::{Error, ErrorKind, Program, ProgramList};
use tutti_vst3::{Main, ParamFlags, ParamInfo, Plugin, PluginUnits, ProgramListInfo, UnitId};

use crate::vst3::error_map;
use crate::vst3::params::readable_units;

/// The program change parameters that belong to a unit.
pub(crate) fn program_params<S: Main>(plugin: &mut Plugin<S>) -> Vec<ParamInfo> {
    let Some(params) = plugin.params() else {
        return Vec::new();
    };
    // A parameter the controller cannot describe is one it cannot be asked about.
    params
        .iter()
        .filter_map(Result::ok)
        .filter(|info| info.flags.contains(ParamFlags::IS_PROGRAM_CHANGE) && info.unit.is_some())
        .collect()
}

/// The units that have a program list, each with its list, in the plugin's order. A unit the controller cannot describe
/// is left out, as it is of the parameters' units, and so is one whose list the plugin does not have. `call` starts
/// an error's reason.
pub(crate) fn unit_lists<S: Main>(
    view: &PluginUnits<'_, S>,
    call: &str,
) -> Result<Vec<(UnitId, ProgramListInfo)>, Error> {
    let mut all = Vec::new();
    for unit in readable_units(view) {
        let Some(list) = unit.program_list else {
            continue;
        };
        match view.program_list(list) {
            Ok(info) => all.push((unit.id, info)),
            // The unit names a list the plugin does not have, as the SDK's mda effects do: it has no programs.
            Err(e) if e.kind() == tutti_vst3::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(call, "a unit's program list", e)),
        }
    }
    Ok(all)
}

pub(crate) fn programs<S: Main>(plugin: &mut Plugin<S>) -> Result<Vec<ProgramList>, Error> {
    let params = program_params(plugin);
    let mut all = Vec::new();
    if params.is_empty() {
        return Ok(all);
    }
    let Some(view) = plugin.units() else {
        return Ok(all);
    };
    for (unit, list) in unit_lists(&view, "programs")? {
        // A list with no parameter has nothing to choose from it with.
        let Some(param) = params.iter().find(|param| param.unit == Some(unit)) else {
            continue;
        };
        let programs = view
            .programs(list.id)
            .map_err(|e| failed("programs", "a program list", e))?
            .map(|program| {
                let program = program.map_err(|e| failed("programs", "a program's name", e))?;
                Ok(Program {
                    value: param.step_value(program.index),
                    name: program.name,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        // A program past the last step would get the last step's value, and choose another program.
        if list.program_count > param.step_count.saturating_add(1) {
            return Err(Error::new(
                ErrorKind::Malformed,
                format!(
                    "programs: a list of {} programs, chosen by a parameter of {} steps",
                    list.program_count, param.step_count
                ),
            ));
        }
        all.push(ProgramList {
            name: list.name,
            param: param.id,
            programs,
        });
    }
    Ok(all)
}

pub(crate) fn failed(call: &str, what: &str, error: tutti_vst3::Error) -> Error {
    error_map::vst3(format!("{call}: {what} could not be read"), error)
}
