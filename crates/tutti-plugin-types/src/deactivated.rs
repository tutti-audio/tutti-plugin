use tutti_units::Normalized;

use crate::{Error, Notice, ParamId};

/// A plugin that was just deactivated, and what was left over.
#[derive(Debug)]
#[non_exhaustive]
pub struct Deactivated<P> {
    /// The plugin, no longer active.
    pub plugin: P,
    /// The error of a VST 3 plugin that did not want to stop. It is deactivated anyway.
    pub stop_error: Option<Error>,
    /// Parameter values that were set but may not have reached the plugin, sorted by id.
    ///
    /// To keep them, set them again after the next activation.
    pub pending: Vec<(ParamId, Normalized)>,
    /// What the plugin told your app that you had not taken yet.
    ///
    /// A change of the tail is left out, because the next activation reads the tail again.
    pub notices: Vec<Notice>,
}

impl<P> Deactivated<P> {
    /// Creates a value with `plugin` and nothing left over. A host does this.
    pub fn new(plugin: P) -> Deactivated<P> {
        Deactivated {
            plugin,
            stop_error: None,
            pending: Vec::new(),
            notices: Vec::new(),
        }
    }
    /// Changes the plugin with a function, and keeps the rest.
    pub fn map<Q>(self, change: impl FnOnce(P) -> Q) -> Deactivated<Q> {
        Deactivated {
            plugin: change(self.plugin),
            stop_error: self.stop_error,
            pending: self.pending,
            notices: self.notices,
        }
    }
}
