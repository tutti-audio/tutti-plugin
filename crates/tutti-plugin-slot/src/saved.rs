//! What is kept of a slot.

use tutti_plugin_db::PluginId;
use tutti_plugin_types::{Activation, ParamId, State};
use tutti_units::Normalized;

/// All that is known of a slot's plugin: enough to give it to another instance, to show it, and to
/// turn its knobs where it cannot be loaded.
///
/// You get one from [`PluginSlot::save`](crate::PluginSlot::save) or
/// [`PluginSlot::to_saved`](crate::PluginSlot::to_saved), and give it to
/// [`PluginSlot::from_saved`](crate::PluginSlot::from_saved) or
/// [`PluginSlot::restore`](crate::PluginSlot::restore).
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
}

/// One knob of a [`SavedSlot`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SavedParam {
    /// The parameter.
    pub id: ParamId,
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
                value: Normalized::MAX,
                is_newer: true,
            }],
            activation: None,
        };
        let written = serde_json::to_string(&saved).expect("written");
        let read: SavedSlot = serde_json::from_str(&written).expect("read");
        assert_eq!(read, saved);
    }
}
