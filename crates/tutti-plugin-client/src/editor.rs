//! A plugin's editor, in a window the server makes, its own or inside the app's: [`Editor`].

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tutti_plugin_types::{EditorSize, Error, ErrorKind, InstanceId};

use crate::Reply;
use crate::connection::Connection;
use crate::reply;
use tutti_plugin_wire::{Answer, Ask, Parent};

/// A plugin's editor, shown in a window the server makes, from [`Plugin::editor`](crate::Plugin::editor) or
/// [`Controller::editor`](crate::Controller::editor). It is opened one of two ways.
///
/// - [`open`](Self::open_window): in a window of the server's own, on every system. The server sizes it to the editor, shows
///   it, applies the sizes the plugin asks for and tells the plugin the display's scale (Windows and Linux; macOS sizes
///   are logical). The app has no window to run and no event loop to serve.
/// - [`open_in`](Self::open_in): inside a window of the app's, on X11 and Windows. The server puts a window of its own
///   into it and the editor into that. The app lays it out as it does with the in-process host's `Editor`:
///   [`size`](Self::size), [`can_resize`](Self::can_resize), [`adjust_size`](Self::adjust_size),
///   [`set_size`](Self::set_size), [`set_scale`](Self::set_scale).
///
/// Either way the server gives the editor the keyboard and the focus itself, and:
///
/// - The plugin, or the window's user, closing the editor closes it first and is then told as
///   [`Notice::EditorClosed`](crate::Notice::EditorClosed); so is a CLAP plugin that says its editor is gone, and an
///   app's window destroyed with the editor in it.
/// - A plugin that asks to be shown is told as [`Notice::EditorRequested`](crate::Notice::EditorRequested), for the
///   app to [`open`](Self::open_window); an open one in a window of the server's is raised.
/// - A plugin that asks for another size: in the server's window it gets it at once, and the app is told nothing. In a
///   window of the app's the plugin is answered no and the app is told
///   [`Notice::EditorResize`](crate::Notice::EditorResize): it resizes its window and calls
///   [`set_size`](Self::set_size), or ignores it.
/// - Activating and deactivating keep the editor open. Closing or dropping the plugin, and the server ending, close it.
///
/// A window of the server's own is not kept above the app's. On Windows, [`open`](Self::open_window) lets the server put it in
/// front, which works when the app is the foreground process at the call, as it is when its user asks for the editor;
/// otherwise the window's taskbar button flashes. On macOS a process that is not the active one may be kept from
/// putting the window in front or giving it the keyboard until its user clicks it.
///
/// # Inside a window of the app's
///
/// Sizes are in the units of the app's window: physical pixels for a per-monitor DPI aware window on Windows, and on
/// X11. The editor is at the window's top left; an app with several editors gives each a window of its own.
///
/// The app keeps its window until the [`close`](Self::close) is answered. A window destroyed before that takes the
/// editor's with it, and the editor is closed afterwards, with its plugin's windows already gone, which not every
/// plugin takes well.
///
/// **On Windows the two processes' input is then attached**, and the app must **never wait on a [`Reply`] on the thread
/// that runs the parent window**: poll it, or wait elsewhere. The server's calls into the plugin and on its own window
/// can send messages to that thread and wait for them (creating and destroying a window inside it, moving the focus,
/// a pointer's click or wheel passed up to it), so a thread waiting for a reply can wait forever. The same attachment
/// lets a hung plugin hang the app's window; [`Server::kill`](crate::Server::kill) ends it.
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
    /// The reply fails as the in-process `Editor::open_in` does, and nothing of the editor or its window is left:
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is open already.
    /// - [`ErrorKind::Unsupported`]: the plugin has no editor for this window system, or the server has no display (no
    ///   `DISPLAY` on Linux, a session without a window server). Loading and audio work without one.
    /// - [`ErrorKind::Refused`] or the binding's kind: the plugin did not make, attach or show its editor.
    pub fn open_window(&mut self, title: &str) -> Reply<()> {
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

    /// Puts a window of the server's into `parent`, opens the editor in it at `scale` (`2.0` being 200%) and shows it.
    /// The reply has the editor's size, for the app to give `parent`.
    ///
    /// `parent` is taken by its id and not kept: the app keeps its window until a [`close`](Self::close) is answered.
    /// It is a window of the display the server was started on, on X11, and a window of this desktop on Windows.
    ///
    /// # Errors
    ///
    /// The reply fails at once, and the server is not asked:
    ///
    /// - [`ErrorKind::Unsupported`]: a window of a system without embedding (AppKit, Wayland). [`open`](Self::open_window)
    ///   opens the editor in a window of the server's there.
    /// - [`ErrorKind::InvalidInput`]: `parent` gives no handle.
    ///
    /// It fails as [`open`](Self::open_window) does otherwise, and nothing of the editor or its window is left:
    ///
    /// - [`ErrorKind::InvalidInput`]: no window has `parent`'s id, it is a window of the other window system, or
    ///   `scale` is not a positive normal number.
    /// - [`ErrorKind::Unsupported`]: a server on macOS, which has no embedding.
    pub fn open_in(&mut self, parent: &impl HasWindowHandle, scale: f64) -> Reply<EditorSize> {
        let parent = match window_id(parent) {
            Ok(parent) => parent,
            Err(error) => return Reply::failed(error, Arc::clone(self.connection), reply::taken),
        };
        self.connection.ask(
            self.plugin,
            Ask::OpenEditorIn { parent, scale },
            |answer| match answer? {
                Answer::Embedded(size) => Ok(size),
                _ => Err(another("open")),
            },
        )
    }

    /// The size of the editor.
    ///
    /// # Errors
    ///
    /// As the in-process `Editor::size`: [`ErrorKind::InvalidInput`] without an open editor,
    /// [`ErrorKind::Malformed`] and [`ErrorKind::Refused`] for a plugin that gives no size.
    pub fn size(&mut self) -> Reply<EditorSize> {
        self.connection
            .ask(self.plugin, Ask::EditorSize, |answer| match answer? {
                Answer::EditorSize(size) => Ok(size),
                _ => Err(another("size")),
            })
    }

    /// Whether the editor's user may resize it; false without an open editor.
    ///
    /// # Errors
    ///
    /// The server has ended.
    pub fn can_resize(&mut self) -> Reply<bool> {
        self.connection
            .ask(self.plugin, Ask::EditorCanResize, |answer| match answer? {
                Answer::EditorCanResize(can) => Ok(can),
                _ => Err(another("can_resize")),
            })
    }

    /// The size the plugin would have for `size`, for an editor inside a window of the app's, as its user drags that
    /// window. The editor's size does not change.
    ///
    /// # Errors
    ///
    /// As the in-process `Editor::adjust_size`, and [`ErrorKind::InvalidInput`] for an editor in a window of the
    /// server's, which asks the plugin itself as its user drags.
    pub fn adjust_size(&mut self, size: EditorSize) -> Reply<EditorSize> {
        let ask = Ask::EditorAdjustSize { size };
        self.connection
            .ask(self.plugin, ask, |answer| match answer? {
                Answer::EditorSize(size) => Ok(size),
                _ => Err(another("adjust_size")),
            })
    }

    /// Tells the editor its new size: the app has resized its window.
    ///
    /// # Errors
    ///
    /// As the in-process `Editor::set_size`, and [`ErrorKind::InvalidInput`] for an editor in a window of the
    /// server's, whose size is the server's to give.
    pub fn set_size(&mut self, size: EditorSize) -> Reply<()> {
        let ask = Ask::EditorSetSize { size };
        self.connection
            .ask(self.plugin, ask, |answer| match answer? {
                Answer::EditorSet => Ok(()),
                _ => Err(another("set_size")),
            })
    }

    /// Tells the editor a new scale: the app's window moved to a display of another one. The plugin may then ask for
    /// another size.
    ///
    /// # Errors
    ///
    /// As the in-process `Editor::set_scale`, and [`ErrorKind::InvalidInput`] for an editor in a window of the
    /// server's, which is told the scale of the display it is on.
    pub fn set_scale(&mut self, scale: f64) -> Reply<()> {
        let ask = Ask::EditorSetScale { scale };
        self.connection
            .ask(self.plugin, ask, |answer| match answer? {
                Answer::EditorSet => Ok(()),
                _ => Err(another("set_scale")),
            })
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
    /// It is true once an [`open`](Self::open_window) has been answered, and false once a [`close`](Self::close) has been,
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

/// The id of `parent`, when it is of a window system with windows one process can put inside another's.
fn window_id(parent: &impl HasWindowHandle) -> Result<Parent, Error> {
    let none = |why: &str| Error::new(ErrorKind::InvalidInput, format!("open: {why}"));
    let handle = parent
        .window_handle()
        .map_err(|_| none("the window gave no handle"))?;
    let system = match handle.as_raw() {
        RawWindowHandle::Xlib(window) => {
            // A `c_ulong`, which is 32 bits wide on some systems and 64 on others.
            return u32::try_from(i128::from(window.window))
                .map(Parent::X11)
                .map_err(|_| none("no X11 window has such an id"));
        }
        RawWindowHandle::Xcb(window) => return Ok(Parent::X11(window.window.get())),
        RawWindowHandle::Win32(window) => {
            return Ok(Parent::Win32(window.hwnd.get() as u64));
        }
        RawWindowHandle::AppKit(_) => "AppKit",
        RawWindowHandle::Wayland(_) => "Wayland",
        _ => "this window system",
    };
    Err(Error::new(
        ErrorKind::Unsupported,
        format!(
            "open: no editor can be put into a window of {system}; `open` shows it in a window of the server's"
        ),
    ))
}

fn another(call: &str) -> Error {
    Error::new(
        ErrorKind::Malformed,
        format!("{call}: another call's answer"),
    )
}
