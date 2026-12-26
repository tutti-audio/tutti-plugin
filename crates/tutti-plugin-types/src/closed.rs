use std::fmt;

use tutti_units::Losses;

use crate::Error;

/// What was left over when a plugin was closed.
#[derive(Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Closed {
    /// The error of a VST 3 plugin that did not want to stop. It is closed anyway.
    pub stop_error: Option<Error>,
    /// The messages the plugin logged that your app had not taken yet, oldest first. Only CLAP
    /// plugins log.
    pub plugin_logs: Vec<PluginLog>,
    /// How many messages of the plugin's log were lost, from when it was loaded until it was
    /// closed.
    pub plugin_logs_lost: Losses,
}

/// A message that a CLAP plugin logged.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PluginLog {
    /// How serious the plugin says it is.
    pub severity: LogSeverity,
    /// The text of the message.
    pub text: String,
}

/// How serious a plugin says a log message is, as in CLAP's `clap_log_severity`.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{LogSeverity, PluginLog};
///
/// fn print(log: &PluginLog) {
///     println!("{}: {}", log.severity, log.text);
/// }
/// assert_eq!(LogSeverity::Warning.to_string(), "warning");
/// assert_eq!(LogSeverity::Other(9).to_string(), "severity 9");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

impl fmt::Display for LogSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LogSeverity::Debug => "debug",
            LogSeverity::Info => "info",
            LogSeverity::Warning => "warning",
            LogSeverity::Error => "error",
            LogSeverity::Fatal => "fatal",
            LogSeverity::HostMisbehaving => "host misbehaving",
            LogSeverity::PluginMisbehaving => "plugin misbehaving",
            LogSeverity::Other(severity) => return write!(f, "severity {severity}"),
        })
    }
}
