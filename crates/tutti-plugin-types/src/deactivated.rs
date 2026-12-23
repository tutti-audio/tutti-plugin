use tutti_units::Normalized;

use crate::{Error, Notice, ParamId};

/// What the end of an activation gives back: the plugin (`P`), and what it had not been given or had not been asked.
#[derive(Debug)]
#[non_exhaustive]
pub struct Deactivated<P> {
    /// The plugin, inactive again.
    pub plugin: P,
    /// The plugin's refusal of `setActive(false)` (VST 3; CLAP's `deactivate` answers nothing), which ended the
    /// activation all the same.
    pub refused: Option<Error>,
    /// The values set that the plugin is not known to have taken, in id order: the app sets them after the next
    /// activation to keep them.
    pub pending: Vec<(ParamId, Normalized)>,
    /// What the plugin told the host and no take had returned. The next activation reads the tail, so a tail change is
    /// not among them.
    pub notices: Vec<Notice>,
}

impl<P> Deactivated<P> {
    /// `plugin`, inactive, with nothing left over.
    pub fn new(plugin: P) -> Deactivated<P> {
        Deactivated {
            plugin,
            refused: None,
            pending: Vec::new(),
            notices: Vec::new(),
        }
    }
    /// The same with the plugin seen as another type.
    pub fn map<Q>(self, change: impl FnOnce(P) -> Q) -> Deactivated<Q> {
        Deactivated {
            plugin: change(self.plugin),
            refused: self.refused,
            pending: self.pending,
            notices: self.notices,
        }
    }
}
