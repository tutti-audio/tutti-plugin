//! What is kept of a slot.

use tutti_plugin_db::PluginId;
use tutti_plugin_types::{Activation, ParamId, State};
use tutti_units::Normalized;

/// All that is known of a slot's plugin: enough to give it to another instance, to show it, and to
/// turn its knobs where it cannot be loaded.
///
/// You get one from [`PluginSlot::save`](crate::PluginSlot::save) or
/// [`PluginSlot::to_saved`](crate::PluginSlot::to_saved), and give it to a new slot (`from_saved`,
/// or `in_process_from_saved`) or to [`PluginSlot::restore`](crate::PluginSlot::restore).
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SavedSlot {
    /// Which plugin this is of, its format with it, or `None` for a slot that never had one.
    pub plugin: Option<PluginId>,
    /// The plugin's own state, or `None` for a plugin that keeps none or has not been saved.
    pub state: Option<State>,
    /// Every knob of the slot.
    pub params: Vec<SavedParam>,
    /// The ports, the layout and the latency of the last activation.
    pub activation: Option<Activation>,
    /// What [`PluginSlot::set_bypass`](crate::PluginSlot::set_bypass) last said, where no knob
    /// of the slot has it: a plugin with a parameter for its bypass keeps it in that knob.
    pub bypass: Option<bool>,
    /// The parameter that bypasses the plugin, where it has one. Its knob among
    /// [`params`](Self::params) alone says whether it is bypassed, and `bypass` is `None`.
    pub bypass_param: Option<ParamId>,
    /// The name of the track that [`PluginSlot::set_track`](crate::PluginSlot::set_track) last
    /// told, if it had one. The rest of what is told of a track is not kept.
    pub track_name: Option<String>,
}

/// One knob of a [`SavedSlot`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SavedParam {
    /// The parameter.
    pub id: ParamId,
    /// What the plugin calls it, for a slot that shows it with no plugin there.
    pub name: String,
    /// What the knob was at.
    pub value: Normalized,
    /// The value was given after [`SavedSlot::state`] was made, so it goes over it.
    pub is_newer: bool,
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;

    #[test]
    fn a_saved_slot_is_read_back_as_it_was_written() {
        let saved = SavedSlot {
            plugin: Some("clap:com.example.synth".parse().expect("an id")),
            state: Some(State::new(vec![1, 2, 3])),
            params: vec![SavedParam {
                id: ParamId::new(7),
                name: "Gain".to_owned(),
                value: Normalized::MAX,
                is_newer: true,
            }],
            activation: None,
            bypass: Some(true),
            bypass_param: Some(ParamId::new(7)),
            track_name: Some("Lead".to_owned()),
        };
        let written = serde_json::to_string(&saved).expect("written");
        let read: SavedSlot = serde_json::from_str(&written).expect("read");
        assert_eq!(read, saved);
    }
}
