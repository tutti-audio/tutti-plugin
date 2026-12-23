use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use tutti_buffers::Float;
use tutti_plugin_db::Format;
use tutti_plugin_types::{
    Closed, Error, ErrorKind, InstanceId, Notice, ParamInfo, Ports, Setup, State,
};

use crate::Editor;
use crate::Reply;
use crate::activation::{self, Activate};
use crate::connection::Connection;
use tutti_plugin_wire::{Answer, Ask};

/// A loaded plugin in a [`Server`](crate::Server) that is not playing yet.
///
/// It works like the `Plugin` of `tutti-plugin-host`, which runs in your own process. The difference is that the
/// answers come from another process, so most methods return a [`Reply`] to wait for. The errors have the same kinds,
/// plus [`ErrorKind::Gone`] when the server has ended.
///
/// Dropping the plugin closes it, without waiting.
pub struct Plugin {
    connection: Arc<Connection>,
    id: InstanceId,
    format: Format,
    /// Whether the server still has to be told to close it.
    open: bool,
    /// Whether the instance has gone on to another handle, which the drop then leaves alone.
    moved: bool,
}

impl Plugin {
    pub(crate) fn new(connection: Arc<Connection>, id: InstanceId, format: Format) -> Plugin {
        Plugin {
            connection,
            id,
            format,
            open: true,
            moved: false,
        }
    }

    /// Returns the id of this instance.
    ///
    /// Two plugins your app loads never have the same id, even if they are in different servers.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.id
    }

    #[cfg(feature = "ara")]
    pub(crate) fn connection(&self) -> &Arc<Connection> {
        &self.connection
    }

    /// Returns whether this is a CLAP or a VST 3 plugin.
    #[must_use]
    pub fn format(&self) -> Format {
        self.format
    }

    /// Asks for the plugin's audio and event ports.
    ///
    /// Inputs and outputs are separate lists, in the plugin's own order. A port is identified by its index in its list.
    pub fn ports(&mut self) -> Reply<Ports> {
        self.ask(Ask::Ports, |answer| match answer {
            Answer::Ports(ports) => Some(ports),
            _ => None,
        })
    }

    /// Asks for the plugin's parameters, in the plugin's own order.
    ///
    /// Always refer to a parameter by its [`ParamId`](tutti_plugin_types::ParamId), not by its position in this list.
    /// If one parameter cannot be read, its place in the list holds the error.
    pub fn params(&mut self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.ask(Ask::Params, |answer| match answer {
            Answer::Params(params) => Some(params),
            _ => None,
        })
    }

    /// Asks for the plugin's state, so that you can store it in a project or a preset.
    ///
    /// Fails with [`ErrorKind::InvalidInput`] if the state is too large to send between the processes.
    pub fn save(&mut self) -> Reply<State> {
        self.ask(Ask::Save, |answer| match answer {
            Answer::Saved(state) => Some(state),
            _ => None,
        })
    }

    /// Restores a state that was saved earlier.
    ///
    /// Use it only with a state of the same plugin.
    ///
    /// An inactive plugin cannot take the values in [`State::pending`]: [set](crate::Controller::set) those after you
    /// activate it.
    ///
    /// Fails with [`ErrorKind::InvalidInput`] if the state is too large to send between the processes. Nothing is
    /// restored then.
    pub fn restore(&mut self, state: &State) -> Reply<()> {
        self.ask(Ask::Restore(Cow::Borrowed(state)), |answer| match answer {
            Answer::Restored => Some(()),
            _ => None,
        })
    }

    /// Returns the plugin's editor, for showing its window.
    ///
    /// This is always `Some`. If the plugin has no window, opening it fails.
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        Some(Editor::new(&self.connection, self.id))
    }

    /// Returns what the plugin told your app since the last call, such as that it needs a restart. It never waits.
    ///
    /// Call it regularly, and when the host's wake runs. When a [`Reply`] arrives, the notices that the call caused
    /// have arrived too.
    ///
    /// You get [`Notice::EditorResize`] only for an editor [inside your own window](crate::Editor::open_in). The server
    /// serves the plugin's timers and files itself, so [`Notice::RunLoopChanged`] never comes.
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        self.connection.take_notices(self.id)
    }

    /// Closes the plugin and frees its resources.
    ///
    /// You do not have to wait for the reply: the plugin is closed anyway.
    pub fn close(mut self) -> Reply<Closed> {
        self.open = false;
        self.ask(Ask::Close, |answer| match answer {
            Answer::Closed(closed) => Some(closed),
            _ => None,
        })
    }

    /// Gets the plugin ready to play, and splits it into two halves.
    ///
    /// The [`Controller`](crate::Controller) stays on your main thread, and the [`Processor`](crate::Processor) goes to
    /// your audio thread. The plugin itself plays on a thread in the server.
    ///
    /// `setup` holds the sample rate, the largest block size, and which audio ports to use. `F` is the sample type,
    /// `f32` or `f64`.
    ///
    /// # Errors
    ///
    /// The error holds the plugin, still inactive, so you can try another setup. The kinds are those of a plugin in
    /// your own process, and:
    ///
    /// - [`ErrorKind::Unsupported`]: also if the blocks would be too large to send between the processes.
    /// - [`ErrorKind::Gone`]: the server has ended. There is no plugin to give back then.
    pub fn activate<F: Float>(self, setup: Setup) -> Activate<F> {
        activation::activate(self, setup)
    }

    /// Gives up this handle for another of the same instance.
    pub(crate) fn pass_on(mut self) -> (Arc<Connection>, InstanceId, Format) {
        self.moved = true;
        (Arc::clone(&self.connection), self.id, self.format)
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
        if self.moved {
            return;
        }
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
