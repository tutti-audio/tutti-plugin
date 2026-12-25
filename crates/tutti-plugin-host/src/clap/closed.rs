//! What the end of a CLAP plugin answers: its log.

use tutti_plugin_types::{Closed, LogSeverity, PluginLog};

/// The binding's answer as the layer's.
pub(crate) fn closed_answer(closed: tutti_clap::PluginClosed) -> Closed {
    let mut answer = Closed::default();
    answer.plugin_logs = closed.logs.into_iter().map(log).collect();
    answer.plugin_logs_lost = closed.plugin_logs_lost;
    answer
}

fn log(log: tutti_clap::PluginLog) -> PluginLog {
    use tutti_clap::LogSeverity as Clap;
    let severity = match log.severity {
        Clap::Debug => LogSeverity::Debug,
        Clap::Info => LogSeverity::Info,
        Clap::Warning => LogSeverity::Warning,
        Clap::Error => LogSeverity::Error,
        Clap::Fatal => LogSeverity::Fatal,
        Clap::HostMisbehaving => LogSeverity::HostMisbehaving,
        Clap::PluginMisbehaving => LogSeverity::PluginMisbehaving,
        Clap::Other(raw) => LogSeverity::Other(raw),
        // A severity the binding names after this was written: no value of CLAP's is -1.
        _ => LogSeverity::Other(-1),
    };
    PluginLog {
        severity,
        text: log.text,
    }
}
