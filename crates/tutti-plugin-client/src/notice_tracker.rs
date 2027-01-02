//! What the connection's reader thread keeps up of one activation as the server's notices arrive,
//! before it adds each to those a take returns: the gestures and the edited values of a VST 3
//! plugin and an Audio Unit, which come from the server's main thread (what a CLAP plugin's blocks
//! edit comes with their answers).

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
    /// Keeps up with `notice`, whose value, if it is an edit's, has `turn`. Returns whether the
    /// app is to be told: not of an edit that something newer has replaced.
    pub(crate) fn notice(&self, notice: &Notice, turn: u64) -> bool {
        match (self.format, notice) {
            (Format::Vst3 | Format::Au, Notice::Edit { id, kind }) => self.edit(*id, *kind, turn),
            _ => true,
        }
    }

    /// The end of the plugin's editor ended these CLAP gestures, by parameter and number. A CLAP
    /// gesture is kept up by the answers to blocks, and none may come for a while; an answer on its
    /// way may still say one of them open, and does not open it again. A VST 3 plugin's and an
    /// Audio Unit's ends are among the notices.
    pub(crate) fn editor_ended(&self, gestures: &[(ParamId, u32)]) {
        for &(id, number) in gestures {
            self.gestures.hear(id, number, false);
        }
    }

    fn edit(&self, id: ParamId, kind: EditKind, turn: u64) -> bool {
        match kind {
            EditKind::Begin | EditKind::End => {
                self.gestures.set(id, kind == EditKind::Begin);
                true
            }
            EditKind::Value(value) => self.values.record_plugin_edit(id, value, turn),
        }
    }
}
