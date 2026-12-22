//! What the end of a plugin answers.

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
    /// The values [`Controller::set`](crate::Controller::set) wanted, or the plugin's user set, that the plugin had not
    /// taken, in id order, as [`Controller::unapplied`](crate::Controller::unapplied) lists them: the app
    /// [sets](crate::Controller::set) them after the next activation to keep them.
    pub unapplied: Vec<(ParamId, Normalized)>,
    /// What the plugin told the host and no [`take_notices`](crate::Controller::take_notices) had returned, as that
    /// returns it. A tail change is not among them: the next activation reads the tail. The value of an edit is in
    /// [`unapplied`](Self::unapplied) too when the plugin's processor had not been given it.
    pub notices: Vec<Notice>,
}

/// What [`Controller::close`](crate::Controller::close) and [`Plugin::close`] give back.
#[derive(Debug)]
pub struct Closed {
    pub(crate) refused: Option<Error>,
    #[cfg(feature = "clap")]
    pub(crate) plugin_logs: Vec<tutti_clap::PluginLog>,
    #[cfg(feature = "clap")]
    pub(crate) plugin_logs_lost: tutti_units::Losses,
}

impl Closed {
    /// A plugin that ended with `refused`, and with an empty log in a build that keeps one.
    pub(crate) fn new(refused: Option<Error>) -> Closed {
        Closed {
            refused,
            #[cfg(feature = "clap")]
            plugin_logs: Vec::new(),
            #[cfg(feature = "clap")]
            plugin_logs_lost: tutti_units::Losses::ZERO,
        }
    }

    /// The plugin's refusal of `setActive(false)` (VST 3), when it was still active and refused. It is closed all the
    /// same.
    #[must_use]
    pub fn refused(&self) -> Option<&Error> {
        self.refused.as_ref()
    }
}
