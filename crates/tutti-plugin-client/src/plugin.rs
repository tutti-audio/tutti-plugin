use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use tutti_plugin_db::Format;
use tutti_plugin_types::{Closed, Error, ErrorKind, InstanceId, Notice, ParamInfo, Ports, State};

use crate::Reply;
use crate::connection::Connection;
use crate::wire::{Answer, Ask};

/// A loaded, inactive plugin in a server: `tutti_plugin_host::Plugin` over there, with its calls and their rules.
///
/// What asks the plugin returns a [`Reply`]. A call of the in-process host that fails, fails here with an error of the
/// same kind and reason, its causes as text.
///
/// Dropping it tells the server to close the plugin, without waiting.
pub struct Plugin {
    connection: Arc<Connection>,
    id: InstanceId,
    format: Format,
    /// Whether the server still has to be told to close it.
    open: bool,
}

impl Plugin {
    pub(crate) fn new(connection: Arc<Connection>, id: InstanceId, format: Format) -> Plugin {
        Plugin {
            connection,
            id,
            format,
            open: true,
        }
    }

    /// The name of this instance, unique in this process.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.id
    }

    /// The format of this plugin.
    #[must_use]
    pub fn format(&self) -> Format {
        self.format
    }

    /// The ports the plugin declares, as `tutti_plugin_host::Plugin::ports`.
    pub fn ports(&mut self) -> Reply<Ports> {
        self.ask(Ask::Ports, |answer| match answer {
            Answer::Ports(ports) => Some(ports),
            _ => None,
        })
    }

    /// The parameters the plugin declares, as `tutti_plugin_host::Plugin::params`: one item per declared parameter, in
    /// the plugin's order, an `Err` in its place for one that cannot be read.
    pub fn params(&mut self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.ask(Ask::Params, |answer| match answer {
            Answer::Params(params) => Some(params),
            _ => None,
        })
    }

    /// The plugin's state, as `tutti_plugin_host::Plugin::save`.
    ///
    /// A state too long for a message is refused with [`ErrorKind::InvalidInput`].
    pub fn save(&mut self) -> Reply<State> {
        self.ask(Ask::Save, |answer| match answer {
            Answer::Saved(state) => Some(state),
            _ => None,
        })
    }

    /// Gives the plugin `state`, as `tutti_plugin_host::Plugin::restore`.
    ///
    /// A state too long for a message is refused with [`ErrorKind::InvalidInput`] and not sent.
    pub fn restore(&mut self, state: &State) -> Reply<()> {
        self.ask(Ask::Restore(Cow::Borrowed(state)), |answer| match answer {
            Answer::Restored => Some(()),
            _ => None,
        })
    }

    /// What the plugin told the host since the last take, of what has arrived. It never waits.
    ///
    /// The server takes after each call into the plugin and when the plugin raises its wake, so what a call raised is
    /// here when its reply is. Each [`Notice`] means what it does in `tutti_plugin_host::Plugin::take_notices`.
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        self.connection.take_notices(self.id)
    }

    /// Ends the plugin, as `tutti_plugin_host::Plugin::close`. The plugin is closed whether or not the reply is taken.
    pub fn close(mut self) -> Reply<Closed> {
        self.open = false;
        self.ask(Ask::Close, |answer| match answer {
            Answer::Closed(closed) => Some(closed),
            _ => None,
        })
    }

    fn ask<T: Send + 'static>(
        &mut self,
        ask: Ask<'_>,
        expected: fn(Answer) -> Option<T>,
    ) -> Reply<T> {
        let name = ask.name();
        self.connection.ask(self.id, ask, move |answer| {
            expected(answer?).ok_or_else(|| {
                Error::new(
                    ErrorKind::Malformed,
                    format!("{name}: another call's answer"),
                )
            })
        })
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        if self.open {
            // The reply is dropped at once: nothing waits for the answer.
            drop(
                self.connection
                    .ask(self.id, Ask::Close, |answer| answer.map(drop)),
            );
        }
        self.connection.remove(self.id);
    }
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plugin")
            .field("id", &self.id)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}
