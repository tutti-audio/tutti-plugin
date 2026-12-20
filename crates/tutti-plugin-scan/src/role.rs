use tutti_plugin_db::{PluginId, PluginRecord};

/// What a plugin is for, read off its tags. Never stored: a change to the table needs no rescan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Makes sound from notes.
    Instrument,
    /// Processes audio.
    Effect,
    /// Processes notes.
    NoteEffect,
    /// Measures audio.
    Analyzer,
    /// Anything else, or nothing the tags say.
    Other,
}

/// CLAP's features and the role each gives, in the order a plugin that has several is read: an instrument that also
/// says it is an effect is an instrument.
const CLAP_FEATURES: [(Role, &[&str]); 4] = [
    (Role::Instrument, &["instrument"]),
    (Role::Effect, &["audio-effect"]),
    (Role::NoteEffect, &["note-effect", "note-detector"]),
    (Role::Analyzer, &["analyzer"]),
];

/// The role of a plugin.
///
/// CLAP: its features, `instrument` before `audio-effect` before `note-effect` (and `note-detector`) before
/// `analyzer`. VST3: the first of its tags, which is the first segment of the class's sub-categories: `Instrument`,
/// `Fx`, `Analyzer`, and `Spatial` and `Up-Downmix` (panners and mix converters) as effects. Anything else is
/// [`Role::Other`].
pub fn role(plugin: &PluginRecord) -> Role {
    match plugin.id {
        PluginId::Clap(_) => CLAP_FEATURES
            .iter()
            .find(|(_, names)| {
                names
                    .iter()
                    .any(|name| plugin.tags.iter().any(|t| t == name))
            })
            .map_or(Role::Other, |(role, _)| *role),
        PluginId::Vst3(_) => match plugin.tags.first().map(String::as_str) {
            Some("Instrument") => Role::Instrument,
            Some("Fx" | "Spatial" | "Up-Downmix") => Role::Effect,
            Some("Analyzer") => Role::Analyzer,
            _ => Role::Other,
        },
    }
}
