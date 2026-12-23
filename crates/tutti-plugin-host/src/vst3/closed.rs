//! What the end of a VST 3 plugin answers: its refusal to be deactivated.

use tutti_plugin_types::Closed;

use crate::vst3::error_map;

/// The binding's answer as the layer's.
pub(crate) fn closed_answer(closed: tutti_vst3::PluginClosed) -> Closed {
    let mut answer = Closed::default();
    answer.stop_error = closed
        .refused
        .map(|e| error_map::vst3("close: the plugin refused setActive(false)", e));
    answer
}
