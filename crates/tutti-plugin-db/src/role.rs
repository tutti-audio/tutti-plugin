use crate::{PluginId, PluginRecord};

/// What a plugin is for: an instrument, an effect and so on.
///
/// [`PluginRecord::role`] reads it from the plugin's tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PluginRole {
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

/// CLAP's features and the role each gives, in the order a plugin that has several is read: an
/// instrument that also says it is an effect is an instrument.
const CLAP_FEATURES: [(PluginRole, &[&str]); 4] = [
    (PluginRole::Instrument, &["instrument"]),
    (PluginRole::Effect, &["audio-effect"]),
    (PluginRole::NoteEffect, &["note-effect", "note-detector"]),
    (PluginRole::Analyzer, &["analyzer"]),
];

impl PluginRecord {
    /// Returns what the plugin is for, as its [`tags`](Self::tags) say.
    ///
    /// CLAP: its features, `instrument` before `audio-effect` before `note-effect` (and
    /// `note-detector`) before `analyzer`. VST 3: the first of its tags, which is the first part of
    /// the class's sub-categories: `Instrument`, `Fx`, `Analyzer`, and `Spatial` and `Up-Downmix`
    /// (panners and mix converters) as effects. Audio Units: the type in the id, where mixers and
    /// panners are effects too. Anything else is [`PluginRole::Other`].
    pub fn role(&self) -> PluginRole {
        match self.id {
            PluginId::Clap(_) => CLAP_FEATURES
                .iter()
                .find(|(_, names)| {
                    names
                        .iter()
                        .any(|name| self.tags.iter().any(|tag| tag == name))
                })
                .map_or(PluginRole::Other, |(role, _)| *role),
            PluginId::Vst3(_) => match self.tags.first().map(String::as_str) {
                Some("Instrument") => PluginRole::Instrument,
                Some("Fx" | "Spatial" | "Up-Downmix") => PluginRole::Effect,
                Some("Analyzer") => PluginRole::Analyzer,
                _ => PluginRole::Other,
            },
            PluginId::Au(id) => match &id.kind {
                b"aumu" => PluginRole::Instrument,
                b"aufx" | b"aumf" | b"aumx" | b"auol" | b"aupn" => PluginRole::Effect,
                b"aumi" => PluginRole::NoteEffect,
                _ => PluginRole::Other,
            },
        }
    }
}
