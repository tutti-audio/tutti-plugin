//! What the end of a CLAP plugin answers: its log.

use crate::Closed;

impl Closed {
    /// The `clap.log` messages the app had not taken, oldest first, those logged while the plugin was deactivated and
    /// destroyed among them.
    #[must_use]
    pub fn plugin_logs(&self) -> &[tutti_clap::PluginLog] {
        &self.plugin_logs
    }

    /// The messages of the plugin's log that were lost over its life, the teardown included.
    #[must_use]
    pub fn plugin_logs_lost(&self) -> tutti_units::Losses {
        self.plugin_logs_lost
    }

    pub(crate) fn clap(closed: tutti_clap::PluginClosed) -> Closed {
        Closed {
            refused: None,
            plugin_logs: closed.logs,
            plugin_logs_lost: closed.logs_lost,
        }
    }
}
