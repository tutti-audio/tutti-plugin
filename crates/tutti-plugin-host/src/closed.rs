//! What the end of an activation answers. What the end of a plugin answers is [`Closed`](tutti_plugin_types::Closed).

use tutti_plugin_types::{Error, Notice, ParamId};
use tutti_units::Normalized;

use crate::Plugin;

/// What [`Controller::deactivate`](crate::Controller::deactivate) gives back.
#[derive(Debug)]
#[non_exhaustive]
pub struct Deactivated {
    /// The plugin, inactive again.
    pub plugin: Plugin,
    /// The plugin's refusal of `setActive(false)` (VST 3; CLAP's `deactivate` answers nothing), which ended the
    /// activation all the same.
    pub refused: Option<Error>,
    /// The values [`Controller::set`](crate::Controller::set) gave, or the plugin's user set, that the plugin had not
    /// taken, in id order, as [`Controller::pending`](crate::Controller::pending) lists them: the app
    /// [sets](crate::Controller::set) them after the next activation to keep them.
    pub pending: Vec<(ParamId, Normalized)>,
    /// What the plugin told the host and no [`take_notices`](crate::Controller::take_notices) had returned, as that
    /// returns it. A tail change is not among them: the next activation reads the tail. The value of an edit is in
    /// [`pending`](Self::pending) too when the plugin's processor had not been given it.
    pub notices: Vec<Notice>,
}
