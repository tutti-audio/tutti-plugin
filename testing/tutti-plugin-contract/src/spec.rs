//! The figures the cases expect, written from the specs and the witness's documented behaviour; nothing here is read
//! from the plugin. A figure that differs by format has one value per format.

use tutti_buffers::{ChannelCount, ChannelMap};
#[cfg(feature = "clap")]
use tutti_plugin_db::ClapId;
use tutti_plugin_db::{ClassUid, PluginId};
use tutti_plugin_types::{AudioPort, ErrorKind, EventPort, Ports, Role};
use tutti_shared_plugin::transcript::Kind;

use crate::Format;
use crate::harness::Gap;

/// The CLAP id of the witness.
pub const CLAP_ID: &str = "tutti.shared";
/// A CLAP id the witness does not have.
pub const CLAP_UNKNOWN: &str = "tutti.shared.nope";

/// The class id of the witness's effect (the "Audio Module Class"), as sixteen bytes in memory order.
pub const VST3_COMPONENT: [u8; 16] = *b"tutti-shared-cmp";
/// The class id of the witness's separate controller class.
pub const VST3_CONTROLLER: [u8; 16] = *b"tutti-shared-ctl";
/// A class id the witness's factory does not list.
pub const VST3_UNKNOWN: [u8; 16] = *b"tutti-shared-nop";

/// The persisted id of a class whose `TUID` holds `bytes`: the 32 digits Steinberg prints, which on Windows (where
/// the first three fields of a `TUID` are little-endian integers) is not the memory order.
pub fn class_uid(bytes: [u8; 16]) -> ClassUid {
    let mut printed = bytes;
    if cfg!(windows) {
        printed[..4].reverse();
        printed[4..6].reverse();
        printed[6..8].reverse();
    }
    ClassUid::from(printed)
}

/// The id of the witness's plugin in `format`.
pub fn plugin_id(format: Format) -> PluginId {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => clap_id(CLAP_ID),
        #[cfg(feature = "vst3")]
        Format::Vst3 => PluginId::Vst3(class_uid(VST3_COMPONENT)),
    }
}

/// An id of `format` that names no plugin of the witness.
pub fn unknown_id(format: Format) -> PluginId {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => clap_id(CLAP_UNKNOWN),
        #[cfg(feature = "vst3")]
        Format::Vst3 => PluginId::Vst3(class_uid(VST3_UNKNOWN)),
    }
}

#[cfg(feature = "clap")]
fn clap_id(text: &str) -> PluginId {
    PluginId::Clap(ClapId::new(text.to_owned()).expect("a usable CLAP id"))
}

/// The class a host must not load as a plugin: the witness's controller class. `None` where the format has no
/// separate controller.
pub fn controller_id(format: Format) -> Option<PluginId> {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => None,
        #[cfg(feature = "vst3")]
        Format::Vst3 => Some(PluginId::Vst3(class_uid(VST3_CONTROLLER))),
    }
}

/// What the plugin recorded of a load, in the order the host's calls arrived: CLAP's `init`; VST 3's
/// `IPluginBase::initialize` of the component. A load activates nothing, so no `Activate` or `Setup` follows.
pub fn load_records(format: Format) -> &'static [Kind] {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => &[Kind::Init],
        #[cfg(feature = "vst3")]
        Format::Vst3 => &[Kind::Init, Kind::Connect],
    }
}

/// The cases `format` cannot pass, each with the text its failure must carry. `gaps = N` in a format's test is this
/// list's length and only shrinks.
pub fn gaps(format: Format) -> &'static [Gap] {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => &[],
        #[cfg(feature = "vst3")]
        Format::Vst3 => &[],
    }
}

/// The script word's bits, as the witness documents them: what the plugin declares of itself changes with them.
pub mod script {
    /// The aux input declares 3 channels in a layout no named map holds.
    pub const ODD_AUX: u32 = 1 << 8;
    /// The aux input cannot be read: CLAP gives it `CLAP_INVALID_ID`, VST 3 refuses its bus info.
    pub const BAD_AUX: u32 = 1 << 9;
    /// CLAP: the aux input declares no port type.
    pub const UNTYPED_AUX: u32 = 1 << 10;
}

fn audio_port(name: &str, role: Role, channels: ChannelMap, default_active: bool) -> AudioPort {
    AudioPort {
        name: name.to_owned(),
        role,
        channels,
        default_active,
    }
}

fn note_port(name: &str) -> Vec<EventPort> {
    vec![EventPort {
        name: name.to_owned(),
        channels: ChannelCount::from(16),
    }]
}

/// The ports the witness declares: a main stereo input and output, an aux mono input, and a note port each way of 16
/// channels. A CLAP port has no default-active flag, so its aux input is active; a VST 3 aux bus is not.
pub fn ports(format: Format) -> Ports {
    let aux_active = match format {
        #[cfg(feature = "clap")]
        Format::Clap => true,
        #[cfg(feature = "vst3")]
        Format::Vst3 => false,
    };
    Ports {
        audio_inputs: vec![
            audio_port("Main in", Role::Main, ChannelMap::STEREO, true),
            audio_port("Aux in", Role::Aux, ChannelMap::MONO, aux_active),
        ],
        audio_outputs: vec![audio_port("Main out", Role::Main, ChannelMap::STEREO, true)],
        event_inputs: note_port("Notes in"),
        event_outputs: note_port("Notes out"),
    }
}

/// The aux input once the script makes its layout odd: three channels no named map holds.
pub fn odd_aux() -> ChannelMap {
    ChannelMap::Discrete(ChannelCount::from(3))
}

/// The kind of error a port the plugin makes unreadable gives: CLAP's port with `CLAP_INVALID_ID` is malformed; VST 3's
/// bus info that the plugin refuses is refused.
pub fn unreadable_port(format: Format) -> ErrorKind {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => ErrorKind::Malformed,
        #[cfg(feature = "vst3")]
        Format::Vst3 => ErrorKind::Refused,
    }
}
