//! A plugin's editor, in a window the server makes: [`Editor`].

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use tutti_plugin_types::{Error, ErrorKind, InstanceId};

use crate::Reply;
use crate::connection::Connection;
use crate::wire::{Answer, Ask};

/// A plugin's editor, shown in a window of the server's own, from [`Plugin::editor`](crate::Plugin::editor) or
/// [`Controller::editor`](crate::Controller::editor).
///
/// The server makes the window, opens the plugin's editor in it as the in-process host's `Editor` does, sizes the
/// window to the editor and shows it. It answers what the plugin asks of the window itself: a resize is applied at
/// once, and the display's scale is told on Windows and Linux (macOS sizes are logical). The app has no window to run
/// and no event loop to serve.
///
/// - The window's user closing it closes the plugin's editor first, and is told as
///   [`Notice::EditorClosed`](crate::Notice::EditorClosed); so is a CLAP plugin that says its editor is gone.
/// - A plugin that asks to be shown is told as [`Notice::EditorRequested`](crate::Notice::EditorRequested), for the
///   app to [`open`](Self::open); one whose editor is open has its window raised.
/// - Activating and deactivating keep the editor open. Closing or dropping the plugin, and the server ending, close it.
/// - [`Notice::EditorResize`](crate::Notice::EditorResize) never comes: the window is the server's.
///
/// The window is a window of the server's process, and is not kept above the app's. On Windows, [`open`](Self::open)
/// lets the server put it in front, which works when the app is the foreground process at the call, as it is when its
/// user asks for the editor; otherwise the window's taskbar button flashes. On macOS a process that is not the active
/// one may be kept from putting the window in front or giving it the keyboard until its user clicks it.
pub struct Editor<'a> {
    connection: &'a Arc<Connection>,
    plugin: InstanceId,
}

impl<'a> Editor<'a> {
    pub(crate) fn new(connection: &'a Arc<Connection>, plugin: InstanceId) -> Editor<'a> {
        Editor { connection, plugin }
    }

    /// Opens the editor in a new window titled `title`, sized to the editor, and shows it.
    ///
    /// # Errors
    ///
    /// The reply fails as the in-process `Editor::open` does, and nothing of the editor or its window is left:
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is open already.
    /// - [`ErrorKind::Unsupported`]: the plugin has no editor for this window system, or the server has no display (no
    ///   `DISPLAY` on Linux, a session without a window server). Loading and audio work without one.
    /// - [`ErrorKind::Refused`] or the binding's kind: the plugin did not make, attach or show its editor.
    pub fn open(&mut self, title: &str) -> Reply<()> {
        let title = Cow::Borrowed(title);
        // Before the server is asked, so that it has the foreground to take when it shows the window.
        self.connection.allow_foreground();
        self.connection.ask(
            self.plugin,
            Ask::OpenEditor { title },
            |answer| match answer? {
                Answer::EditorOpened => Ok(()),
                _ => Err(another("open")),
            },
        )
    }

    /// Ends the editor and takes its window down. Nothing happens when it is not open.
    ///
    /// # Errors
    ///
    /// The reply fails when the server has ended, which closed the editor too.
    pub fn close(&mut self) -> Reply<()> {
        self.connection
            .ask(self.plugin, Ask::CloseEditor, |answer| match answer? {
                Answer::EditorClosed => Ok(()),
                _ => Err(another("close")),
            })
    }

    /// Whether the editor is open, as far as the server has said. It never waits.
    ///
    /// It is true once an [`open`](Self::open) has been answered, and false once a [`close`](Self::close) has been,
    /// once the server has told that the window's user or the plugin closed it (no take of the notices is needed for
    /// that) and once the server has ended.
    #[must_use]
    pub fn is_open(&mut self) -> bool {
        self.connection.editor_open(self.plugin)
    }
}

impl fmt::Debug for Editor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Editor")
            .field("plugin", &self.plugin)
            .finish_non_exhaustive()
    }
}

fn another(call: &str) -> Error {
    Error::new(
        ErrorKind::Malformed,
        format!("{call}: another call's answer"),
    )
}
