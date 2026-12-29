//! What the connection's reader thread keeps up of one activation as the server's notices arrive,
//! before it adds each to those a take returns: the edits of a VST 3 plugin and an Audio Unit,
//! which come from the server's main thread (what a CLAP plugin's blocks edit comes with their
//! answers), and the values change of a CLAP plugin or an Audio Unit, which replaces the values not
//! yet taken.

use std::sync::Arc;

use tutti_param::ParamId;
use tutti_plugin_db::Format;
use tutti_plugin_types::{EditKind, Notice};

use crate::gestures::Gestures;
use crate::values::SharedValues;

pub(crate) struct NoticeTracker {
    pub(crate) format: Format,
    pub(crate) gestures: Arc<Gestures>,
    pub(crate) values: Arc<SharedValues>,
}

impl NoticeTracker {
    /// Keeps up with `notice`. Returns whether it is newer than every value set so far of the
    /// parameters it tells of.
    pub(crate) fn notice(&self, notice: &Notice) -> bool {
        match (self.format, notice) {
            (Format::Clap | Format::Au, Notice::ParamsChanged { values: true, .. }) => {
                self.values.lock_table().drop_all_unsent()
            }
            (Format::Vst3 | Format::Au, Notice::Edit { id, kind }) => self.edit(*id, *kind),
            // Nothing says when a VST 3 plugin's values changed among those set.
            (Format::Vst3, Notice::ParamsChanged { values: true, .. }) => false,
            _ => true,
        }
    }

    fn edit(&self, id: ParamId, kind: EditKind) -> bool {
        match kind {
            EditKind::Begin | EditKind::End => {
                self.gestures.set(id, kind == EditKind::Begin);
                true
            }
            // The unit has the value of its own edit. A VST 3 processor is still to be given it.
            EditKind::Value(_) if self.format == Format::Au => {
                self.values.lock_table().drop_unsent_value(id)
            }
            EditKind::Value(value) => self.values.lock_table().record_plugin_edit(id, value),
        }
    }
}
