//! Reads and writes `.vstpreset` files, the files VST 3 hosts and plugins exchange presets in.
//!
//! [`read`] gives the [`State`] a file holds, which you [restore](crate::Plugin::restore) like any
//! other state, with [`StatePurpose::Preset`](crate::StatePurpose::Preset). [`write()`] puts a
//! saved state in a file. Both take the class id of the plugin, which is the one in its
//! [`PluginId::Vst3`](crate::tutti_plugin_db::PluginId::Vst3).
//!
//! A file is read and written through the reader and writer you give, so you open it yourself. This
//! needs no loaded plugin, and works for a plugin in a server too.

use std::io::{Read, Write};

use tutti_plugin_db::ClassUid;
use tutti_plugin_types::{Error, ErrorKind, State};
use tutti_vst3::{ClassId, PresetFile};

use crate::vst3::error_map;

/// Reads the preset of the plugin `class` from `reader`, to its end.
///
/// What the file says about the preset besides the state, such as its category, is left out.
///
/// # Errors
///
/// - [`InvalidInput`](ErrorKind::InvalidInput): the preset is of another plugin, both of whose
///   class ids the message names, or it is longer than 256 MiB.
/// - [`Malformed`](ErrorKind::Malformed): the data is not a preset, ends early, or has no state.
/// - [`Unsupported`](ErrorKind::Unsupported): the preset holds the data of one program or unit and
///   no state of the whole plugin, which a [`State`] cannot carry.
/// - [`Io`](ErrorKind::Io): the reader failed.
///
/// # Examples
///
/// ```no_run
/// use std::fs::File;
///
/// use tutti_plugin_host::tutti_plugin_db::ClassUid;
/// use tutti_plugin_host::{Plugin, StatePurpose, vstpreset};
///
/// fn load_preset(plugin: &mut Plugin, class: &ClassUid) -> Result<(), Box<dyn std::error::Error>> {
///     let state = vstpreset::read(File::open("Pad.vstpreset")?, class)?;
///     plugin.restore(&state, StatePurpose::Preset)?;
///     Ok(())
/// }
/// ```
///
/// # Details
///
/// The component's chunk is [`State::component`] and the controller's [`State::controller`], which
/// is `None` for a file without one and empty for a file with an empty one. Program data beside a
/// component's state is left out, as the SDK's `PresetFile::loadPreset` leaves it.
pub fn read(reader: impl Read, class: &ClassUid) -> Result<State, Error> {
    let preset = PresetFile::read(reader)
        .map_err(|e| error_map::vst3("read: the preset could not be read", e))?;
    if preset.class_id != class_id(class) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!(
                "read: the preset is of the class {}, not of {class}",
                preset.class_id
            ),
        ));
    }
    let Some(component) = preset.component else {
        return Err(match preset.program_data {
            Some(_) => Error::new(
                ErrorKind::Unsupported,
                "read: the preset holds program data alone, which a state cannot carry",
            ),
            None => Error::new(
                ErrorKind::Malformed,
                "read: the preset has no component state",
            ),
        });
    };
    let mut state = State::new(component);
    state.controller = preset.controller;
    Ok(state)
}

/// Writes `state` to `writer` as a preset of the plugin `class`.
///
/// Save the state [for a preset](crate::StatePurpose::Preset). It must have no
/// [pending](State::pending) values, since a file has no place for them: after you set values of an
/// active plugin, run a block or [`flush`](crate::Processor::flush) before you save or deactivate.
/// An inactive plugin saves what its last deactivation left pending.
///
/// # Errors
///
/// - [`InvalidInput`](ErrorKind::InvalidInput): the state has pending values. Nothing is written.
/// - [`Io`](ErrorKind::Io): the writer failed. It may then hold a part of the preset.
///
/// # Examples
///
/// ```no_run
/// use std::fs::File;
///
/// use tutti_plugin_host::tutti_plugin_db::ClassUid;
/// use tutti_plugin_host::{Plugin, StatePurpose, vstpreset};
///
/// fn save_preset(plugin: &mut Plugin, class: &ClassUid) -> Result<(), Box<dyn std::error::Error>> {
///     let state = plugin.save(StatePurpose::Preset)?;
///     vstpreset::write(File::create("Pad.vstpreset")?, class, &state)?;
///     Ok(())
/// }
/// ```
pub fn write(writer: impl Write, class: &ClassUid, state: &State) -> Result<(), Error> {
    if !state.pending.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!(
                "write: the state has {} values the plugin has not received, which a preset cannot hold",
                state.pending.len()
            ),
        ));
    }
    let mut preset = PresetFile::new(class_id(class));
    preset.component = Some(state.component.clone());
    preset.controller = state.controller.clone();
    preset
        .write(writer)
        .map_err(|e| error_map::vst3("write: the preset was not written", e))
}

/// Both hold the id in the order in which it is printed.
fn class_id(class: &ClassUid) -> ClassId {
    ClassId::from_be_bytes(*class.as_bytes())
}

#[cfg(test)]
mod tests {
    use tutti_param::ParamId;
    use tutti_units::Normalized;
    use tutti_vst3::PresetProgramData;

    use super::*;

    const CLASS: &str = "000102030405060708090A0B0C0D0E0F";
    const OTHER: &str = "F0E0D0C0B0A090807060504030201000";

    fn uid(text: &str) -> ClassUid {
        text.parse().expect("a class id")
    }

    fn written(state: &State) -> Vec<u8> {
        let mut file = Vec::new();
        write(&mut file, &uid(CLASS), state).expect("written");
        file
    }

    fn parts() -> State {
        let mut state = State::new(b"component".to_vec());
        state.controller = Some(b"controller".to_vec());
        state
    }

    /// The header of `vstpresetfile.h`: `VST3`, version 1, then the class id's 32 characters.
    #[test]
    fn a_state_is_written_under_its_class_and_read_back() {
        let file = written(&parts());
        assert_eq!(&file[..4], b"VST3");
        assert_eq!(&file[4..8], 1_i32.to_le_bytes());
        assert_eq!(&file[8..40], CLASS.as_bytes());
        assert_eq!(read(file.as_slice(), &uid(CLASS)).expect("read"), parts());
    }

    #[test]
    fn a_preset_of_another_class_names_both() {
        let error = read(written(&parts()).as_slice(), &uid(OTHER)).expect_err("another's");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert!(error.reason().contains(CLASS), "{error}");
        assert!(error.reason().contains(OTHER), "{error}");
    }

    #[test]
    fn a_truncated_preset_is_malformed() {
        let file = written(&parts());
        for length in [0, 47, 60, file.len() - 20 * 2 - 1] {
            let error = read(&file[..length], &uid(CLASS)).expect_err("cut short");
            assert_eq!(error.kind(), ErrorKind::Malformed, "{length}: {error}");
        }
    }

    #[test]
    fn a_missing_controller_part_and_an_empty_one_stay_apart() {
        for controller in [None, Some(Vec::new())] {
            let mut state = State::new(b"component".to_vec());
            state.controller = controller;
            let read = read(written(&state).as_slice(), &uid(CLASS)).expect("read");
            assert_eq!(read, state);
        }
    }

    #[test]
    fn program_data_alone_is_unsupported() {
        let mut preset = PresetFile::new(class_id(&uid(CLASS)));
        preset.program_data = Some(PresetProgramData {
            id: 1,
            data: b"program".to_vec(),
        });
        let mut file = Vec::new();
        preset.write(&mut file).expect("written");
        let error = read(file.as_slice(), &uid(CLASS)).expect_err("no state");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    }

    #[test]
    fn a_state_with_pending_values_is_not_written() {
        let mut state = parts();
        state.pending = vec![(ParamId::new(1), Normalized::MAX)];
        let mut file = Vec::new();
        let error = write(&mut file, &uid(CLASS), &state).expect_err("pending");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert_eq!(file, []);
    }
}
