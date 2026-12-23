//! What the connection's reader thread keeps up of one activation as the server's notices arrive, before it adds each
//! to those a take returns: a VST 3 plugin's edits, which are its controller's, on the server's main thread (what a
//! CLAP plugin's blocks edit comes with their answers), and a CLAP plugin's values change, which replaces the values
//! not yet taken.

use std::sync::Arc;

use tutti_plugin_db::Format;
use tutti_plugin_types::{EditKind, Notice};

use crate::gestures::Gestures;
use crate::values::Values;

pub(crate) struct NoticeTracker {
    pub(crate) format: Format,
    pub(crate) gestures: Arc<Gestures>,
    pub(crate) values: Arc<Values>,
}

impl NoticeTracker {
    pub(crate) fn notice(&self, notice: &Notice) {
        if let (Format::Clap, Notice::ParamsChanged { values: true, .. }) = (self.format, notice) {
            self.values.set().replaced();
        }
        let (Format::Vst3, Notice::Edit { id, kind }) = (self.format, notice) else {
            return;
        };
        match *kind {
            EditKind::Begin => self.gestures.set(*id, true),
            EditKind::End => self.gestures.set(*id, false),
            EditKind::Value(value) => self.values.set().edited(*id, value),
        }
    }
}
