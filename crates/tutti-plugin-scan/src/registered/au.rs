use tutti_au::{Component, FourCc, component_type};
use tutti_plugin_db::{AuId, PluginRecord, non_blank};

/// The kinds of unit that are plugins. The system's list has others too, such as devices and
/// speech.
const PLUGINS: [FourCc; 9] = [
    component_type::EFFECT,
    component_type::MUSIC_EFFECT,
    component_type::MUSIC_DEVICE,
    component_type::GENERATOR,
    component_type::MIDI_PROCESSOR,
    component_type::MIXER,
    component_type::PANNER,
    component_type::FORMAT_CONVERTER,
    component_type::OFFLINE_EFFECT,
];

/// The installed units, in the system's order.
pub(super) fn plugins() -> Vec<PluginRecord> {
    Component::all()
        .filter(|unit| PLUGINS.contains(&unit.id().kind))
        .map(|unit| record(&unit))
        .collect()
}

fn record(unit: &Component) -> PluginRecord {
    let id = unit.id();
    PluginRecord {
        id: AuId {
            kind: id.kind.to_bytes(),
            subtype: id.subtype.to_bytes(),
            manufacturer: id.manufacturer.to_bytes(),
        }
        .into(),
        name: unit.name().unwrap_or_default(),
        vendor: unit.manufacturer_name().and_then(non_blank),
        version: unit.version().map(|version| version.to_string()),
        url: None,
        description: None,
        tags: Vec::new(),
        replaces: Vec::new(),
    }
}
