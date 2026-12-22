use tutti_units::Losses;

use crate::Error;

/// What closing a plugin answers.
///
/// A host builds one from [`Default`], which is a plugin that ended with nothing to say, and sets the fields.
#[derive(Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Closed {
    /// The plugin's refusal of `setActive(false)` (VST 3), when it was still active and refused. It is closed all the
    /// same.
    pub refused: Option<Error>,
    /// The `clap.log` messages the app had not taken, oldest first, those logged while the plugin was deactivated and
    /// destroyed among them. A VST 3 plugin has no log.
    pub plugin_logs: Vec<PluginLog>,
    /// The messages of the plugin's log that were lost over its life, the teardown included.
    pub plugin_logs_lost: Losses,
}

/// One message a plugin logged through CLAP's `clap.log`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PluginLog {
    /// How severe the plugin says it is.
    pub severity: LogSeverity,
    /// The message, as the plugin wrote it.
    pub text: String,
}

/// How severe a plugin says a log message is: CLAP's `clap_log_severity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum LogSeverity {
    /// `CLAP_LOG_DEBUG`.
    Debug,
    /// `CLAP_LOG_INFO`.
    Info,
    /// `CLAP_LOG_WARNING`.
    Warning,
    /// `CLAP_LOG_ERROR`.
    Error,
    /// `CLAP_LOG_FATAL`.
    Fatal,
    /// `CLAP_LOG_HOST_MISBEHAVING`: the plugin says the host broke a rule.
    HostMisbehaving,
    /// `CLAP_LOG_PLUGIN_MISBEHAVING`: the plugin says a plugin broke a rule.
    PluginMisbehaving,
    /// A value CLAP does not define.
    Other(i32),
}
