use tutti_units::Normalized;

use crate::{Error, Notice, ParamId, Report};

/// A plugin that was just deactivated, and what was left over.
///
/// You get this from `Controller::deactivate`.
///
/// # Examples
///
/// Change the plugin inside and keep the leftovers:
///
/// ```
/// use tutti_plugin_types::Deactivated;
///
/// let deactivated = Deactivated::new("synth");
/// assert!(deactivated.pending.is_empty());
///
/// let named = deactivated.map(str::to_uppercase);
/// assert_eq!(named.plugin, "SYNTH");
/// ```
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
    /// The [`Report::ValuesRead`] and [`Report::ValuesTaken`] that were due and that you had not
    /// read: a reading asked for and not yet given is answered with what the plugin had at the
    /// end. A plugin in a server gives them in its stream of reports instead, so for one this is
    /// empty.
    pub reports: Vec<Report>,
}

impl<P> Deactivated<P> {
    /// Creates a value with `plugin` and nothing left over. A host does this.
    ///
    /// See [`Deactivated`] for an example.
    pub fn new(plugin: P) -> Deactivated<P> {
        Deactivated {
            plugin,
            stop_error: None,
            pending: Vec::new(),
            notices: Vec::new(),
            reports: Vec::new(),
        }
    }

    /// Changes the plugin with a function, and keeps the rest.
    ///
    /// See [`Deactivated`] for an example.
    pub fn map<Q>(self, change: impl FnOnce(P) -> Q) -> Deactivated<Q> {
        Deactivated {
            plugin: change(self.plugin),
            stop_error: self.stop_error,
            pending: self.pending,
            notices: self.notices,
            reports: self.reports,
        }
    }
}
