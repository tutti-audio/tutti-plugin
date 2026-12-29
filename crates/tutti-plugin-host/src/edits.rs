//! The edits a plugin's user makes in the plugin's own window, as a format's main side reads them.

use tutti_plugin_types::{Notice, ParamId};
use tutti_units::Normalized;

/// What the plugin's user did since the last read.
#[derive(Debug, Default)]
pub(crate) struct Edits {
    /// [`Notice::Edit`]s and the edit groups' ends, in order.
    pub(crate) notices: Vec<Notice>,
    /// The values the plugin's processor has not heard of, the latest per parameter.
    pub(crate) values: Vec<(ParamId, Normalized)>,
    /// The values the plugin has already, the latest last: one set before and still waiting for it
    /// is older.
    pub(crate) taken: Vec<(ParamId, Normalized)>,
    /// The plugin asked for its editor.
    pub(crate) editor: bool,
}

impl Edits {
    /// Adds what `later` read after these.
    pub(crate) fn append(&mut self, later: Edits) {
        self.notices.extend(later.notices);
        self.values.extend(later.values);
        self.taken.extend(later.taken);
        self.editor |= later.editor;
    }
}
