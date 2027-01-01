use tutti_units::Normalized;

use crate::{Error, ParamId};

/// A plugin that was just deactivated, and what was left over.
///
/// You get this from `Controller::deactivate`. What the plugin told your app and you had not read
/// is not here: it stays in the stream of reports, which a plugin in a server has beside it, and
/// one in your own process takes with it (`Plugin::try_next_report`).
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
    /// The plugin keeps them: its next activation gives them to it, and what it saves until then
    /// has them in [`State::pending`](crate::State::pending). A restore, a preset, or a change the
    /// plugin or its user makes replaces them. You need not set them. Keep this list for a plugin
    /// in a server: should the server end before the next activation, the values it kept end with
    /// it, and these are yours to set on the plugin you load in its place. Setting them on this one
    /// does no harm.
    pub pending: Vec<(ParamId, Normalized)>,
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
        }
    }
}
