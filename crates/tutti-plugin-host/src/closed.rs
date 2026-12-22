//! What the end of a plugin answers.

use std::fmt;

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
pub struct Closed {
    refused: Option<Error>,
    #[cfg(feature = "clap")]
    plugin_logs: Vec<tutti_clap::PluginLog>,
    #[cfg(feature = "clap")]
    plugin_logs_lost: tutti_units::Losses,
}

impl fmt::Debug for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Closed");
        out.field("refused", &self.refused);
        #[cfg(feature = "clap")]
        out.field("plugin_logs", &self.plugin_logs)
            .field("plugin_logs_lost", &self.plugin_logs_lost);
        out.finish()
    }
}

impl Closed {
    /// The plugin's refusal of `setActive(false)` (VST 3), when it was still active and refused. It is closed all the
    /// same.
    #[must_use]
    pub fn refused(&self) -> Option<&Error> {
        self.refused.as_ref()
    }

    /// The `clap.log` messages the app had not taken, oldest first, those logged while the plugin was deactivated and
    /// destroyed among them.
    #[cfg(feature = "clap")]
    #[must_use]
    pub fn plugin_logs(&self) -> &[tutti_clap::PluginLog] {
        &self.plugin_logs
    }

    /// The messages of the plugin's log that were lost over its life, the teardown included.
    #[cfg(feature = "clap")]
    #[must_use]
    pub fn plugin_logs_lost(&self) -> tutti_units::Losses {
        self.plugin_logs_lost
    }

    #[cfg(feature = "clap")]
    pub(crate) fn clap(closed: tutti_clap::PluginClosed) -> Closed {
        Closed {
            refused: None,
            plugin_logs: closed.logs,
            plugin_logs_lost: closed.logs_lost,
        }
    }

    #[cfg(feature = "vst3")]
    pub(crate) fn vst3(closed: tutti_vst3::Closed) -> Closed {
        Closed {
            refused: closed
                .refused
                .map(|e| crate::error_map::vst3("close: the plugin refused setActive(false)", e)),
            #[cfg(feature = "clap")]
            plugin_logs: Vec::new(),
            #[cfg(feature = "clap")]
            plugin_logs_lost: tutti_units::Losses::ZERO,
        }
    }
}
