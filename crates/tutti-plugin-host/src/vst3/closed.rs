//! What the end of a VST 3 plugin answers: its refusal to be deactivated.

use crate::Closed;
use crate::vst3::error_map;

impl Closed {
    pub(crate) fn vst3(closed: tutti_vst3::Closed) -> Closed {
        Closed::new(
            closed
                .refused
                .map(|e| error_map::vst3("close: the plugin refused setActive(false)", e)),
        )
    }
}
