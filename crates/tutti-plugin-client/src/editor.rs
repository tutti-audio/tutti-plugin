//! A plugin's editor, in a window the server makes, its own or inside the app's: [`Editor`].

use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Poll, ready};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tutti_plugin_types::hosting;
use tutti_plugin_types::{EditorSize, Error, ErrorKind, InstanceId};

use crate::Reply;
use crate::connection::Connection;
use crate::reply::ready;
use tutti_plugin_wire::{Ask, Parent};

/// A plugin's own window, run by its server.
///
/// There are two ways to show it:
///
/// - [`open_window`](Self::open_window) opens it in a new window. This works on every platform, and
///   your app does not need a window or an event loop.
/// - [`open_in`](Self::open_in) puts it inside a window of your app. This works on Windows and X11.
///   [`can_open_in`](Self::can_open_in) says whether it works with a window of yours.
///
/// The editor stays open when you activate or deactivate the plugin. It closes when the plugin is
/// closed or dropped, or when the server ends.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
///
/// # fn example(plugin: &mut tutti_plugin_client::Plugin) -> Result<(), Box<dyn std::error::Error>> {
/// let mut editor = plugin.editor().ok_or("this plugin has no window")?;
/// editor.open_window("My synth").wait_timeout(Duration::from_secs(10))?;
/// # Ok(())
/// # }
/// ```
///
/// Open the editor inside a window of your app, and keep the two the same size:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::raw_window_handle::HasWindowHandle;
/// use tutti_plugin_client::{Editor, EditorSize};
///
/// fn embed(
///     editor: &mut Editor<'_>,
///     window: &impl HasWindowHandle,
///     requested_size: EditorSize,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     // Make your window as large as the editor. 1.0 is a display at 100 %.
///     let size = editor.open_in(window, 1.0).wait_timeout(timeout)?;
///     println!("the editor is {size:?}");
///
///     // Your user resized the window: give the editor the size, and take the one it became.
///     let size = editor.resize(requested_size).wait_timeout(timeout)?;
///     println!("now {size:?}");
///     editor.close().wait_timeout(timeout)?;
///     Ok(())
/// }
/// ```
///
/// # Notices
///
/// Take the plugin's notices to follow its window:
///
/// - [`Notice::EditorClosed`](crate::Notice::EditorClosed): the user or the plugin closed the
///   editor, or your window was destroyed.
/// - [`Notice::EditorRequested`](crate::Notice::EditorRequested): the plugin wants its editor to be
///   shown. If it is open in its own window, that window comes to the front.
/// - [`Notice::EditorResize`](crate::Notice::EditorResize): the plugin wants another size inside
///   your window. Resize your window and call [`set_size`](Self::set_size), or ignore it. An editor
///   in its own window is resized for you.
///
/// # In its own window
///
/// On Windows the new window comes to the front if your app is in front when you call
/// `open_window`; otherwise its button in the taskbar flashes. It is not kept above your app's
/// windows.
///
/// On macOS the window stays above your app's windows while your app is in front. It is hidden when
/// another app comes to the front, and comes back with yours. It may not have the keyboard until the
/// user clicks it. A hidden window is still open: no notice is sent, and a minimised window stays
/// minimised. Called while your app is not in front, `open_window` succeeds and the window appears
/// once your app is. The plugin's own windows are kept above too, with its editor.
/// A dialog of the plugin's is not hidden; it stays behind the other app.
///
/// This is so only for an app with an icon in the Dock, which the user can always bring to the
/// front. The window of a command-line program or of a menu bar app is an ordinary one, shown at
/// once.
///
/// Your app is the process that started the server. With a server started through another program
/// that stays running, such as a shell script that does not `exec`, the window is an ordinary one.
///
/// # Inside your window
///
/// Sizes are in physical pixels on X11, and also on Windows if your window is per-monitor DPI
/// aware. The editor is at the top left of your window. Give each editor a window of its own.
///
/// Keep your window until [`close`](Self::close) has been answered. Some plugins do not cope with a
/// window that disappears.
///
/// **On Windows, never wait for a [`Reply`] on the thread that runs your window.** The plugin's
/// window sends messages to that thread and waits for them, so both can wait for ever. Use
/// [`Reply::try_wait`] there, or wait on another thread. For the same reason a plugin that hangs
/// can freeze your window; [`Server::kill`](crate::Server::kill) frees it.
pub struct Editor<'a> {
    connection: &'a Arc<Connection>,
    plugin: InstanceId,
}

impl<'a> Editor<'a> {
    pub(crate) fn new(connection: &'a Arc<Connection>, plugin: InstanceId) -> Editor<'a> {
        Editor { connection, plugin }
    }

    /// Returns whether [`open_in`](Self::open_in) can put an editor inside `parent`, on this
    /// window system.
    ///
    /// It is `true` for a window of Windows or of X11, and `false` on macOS and Wayland, and for a
    /// window that gives no handle. Use it to decide what to show your user, for example before
    /// you make a window for the editor. It reads the window's handle alone and asks nothing of a
    /// server, so `open_in` can still fail.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::Editor;
    /// use tutti_plugin_client::raw_window_handle::HasWindowHandle;
    ///
    /// # fn example(
    /// #     editor: &mut Editor<'_>,
    /// #     window: &impl HasWindowHandle,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// let timeout = Duration::from_secs(10);
    /// if Editor::can_open_in(window) {
    ///     editor.open_in(window, 1.0).wait_timeout(timeout)?;
    /// } else {
    ///     editor.open_window("My synth").wait_timeout(timeout)?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn can_open_in(parent: &impl HasWindowHandle) -> bool {
        window_id(parent).is_ok()
    }

    /// Opens the editor in a new window with this title.
    ///
    /// The window gets the size of the editor.
    ///
    /// # Errors
    ///
    /// The editor stays closed.
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is already open.
    /// - [`ErrorKind::Unsupported`]: the plugin has no window for this platform, or there is no
    ///   display, as on a server without a screen. The plugin can still play audio.
    /// - [`ErrorKind::Refused`]: the plugin could not open its editor. A plugin can also fail with
    ///   another kind.
    ///
    /// See [`Editor`]'s [examples](Editor#examples).
    pub fn open_window(&mut self, title: &str) -> Reply<()> {
        let title = Cow::Borrowed(title);
        // Before the server is asked, so that it has the foreground to take when it shows the window.
        self.connection.allow_foreground();
        self.connection
            .ask_for(self.plugin, Ask::OpenEditor { title })
    }

    /// Opens the editor inside `parent`, a window of your app. The reply holds the size of the
    /// editor: make your window this large.
    ///
    /// `scale` is the scale of the display, where `2.0` means 200%.
    ///
    /// `parent` is not kept, so make sure your window exists until [`close`](Self::close) has been
    /// answered. On X11 it must be on the display the server was started on.
    ///
    /// # Errors
    ///
    /// The editor stays closed. The errors are those of [`open_window`](Self::open_window), and:
    ///
    /// - [`ErrorKind::Unsupported`]: this platform cannot show one app's window inside another
    ///   (macOS and Wayland). Use [`open_window`](Self::open_window) there;
    ///   [`can_open_in`](Self::can_open_in) tells the two apart beforehand.
    /// - [`ErrorKind::InvalidInput`]: `parent` is not a window of this platform, or `scale` is not
    ///   a positive number.
    ///
    /// See [`Editor`]'s [examples](Editor#examples).
    pub fn open_in(&mut self, parent: &impl HasWindowHandle, scale: f64) -> Reply<EditorSize> {
        let parent = match window_id(parent) {
            Ok(parent) => parent,
            Err(error) => return ready(Err(error), Arc::clone(self.connection)),
        };
        self.connection
            .ask_for(self.plugin, Ask::OpenEditorIn { parent, scale })
    }

    /// Asks for the size of the editor.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is not open.
    /// - [`ErrorKind::Refused`] or [`ErrorKind::Malformed`]: the plugin gives no size, or an
    ///   impossible one.
    pub fn size(&mut self) -> Reply<EditorSize> {
        self.connection.ask_for(self.plugin, Ask::EditorSize)
    }

    /// Asks whether your user may resize the editor. The answer is `false` if the editor is not
    /// open.
    ///
    /// # Errors
    ///
    /// The server has ended.
    pub fn can_resize(&mut self) -> Reply<bool> {
        self.connection.ask_for(self.plugin, Ask::EditorCanResize)
    }

    /// Asks which size the plugin would use for `size`, without changing anything.
    ///
    /// Use it while your user drags your window.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is not open, `size` is larger than `i32::MAX`, or
    ///   the editor is in its own window, where this happens for you.
    /// - [`ErrorKind::Refused`] or [`ErrorKind::Malformed`]: the plugin gives no size, or an
    ///   impossible one.
    ///
    /// See [`Editor`]'s [examples](Editor#examples).
    pub fn adjust_size(&mut self, size: EditorSize) -> Reply<EditorSize> {
        let ask = Ask::EditorAdjustSize { size };
        self.connection.ask_for(self.plugin, ask)
    }

    /// Changes the size of the editor, after your window was resized.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is not open, `size` is larger than `i32::MAX`, or
    ///   the editor is in its own window, whose size the server sets.
    /// - [`ErrorKind::Refused`]: the plugin does not accept the size.
    ///
    /// See [`Editor`]'s [examples](Editor#examples).
    pub fn set_size(&mut self, size: EditorSize) -> Reply<()> {
        let ask = Ask::EditorSetSize { size };
        self.connection.ask_for(self.plugin, ask)
    }

    /// Gives the editor the nearest size to `size` that the plugin takes, after your user resized
    /// your window, and returns the size it has then: make your window that large.
    ///
    /// It is [`can_resize`](Self::can_resize), [`adjust_size`](Self::adjust_size),
    /// [`set_size`](Self::set_size) and [`size`](Self::size) as one reply. An editor that your user
    /// may not resize keeps its size, which is returned. Dropping the reply stops before the next
    /// of these is asked.
    ///
    /// # Errors
    ///
    /// Those of the four. [`ErrorKind::InvalidInput`] if the editor is not open.
    ///
    /// See [`Editor`]'s [examples](Editor#examples).
    pub fn resize(&mut self, size: EditorSize) -> Reply<EditorSize> {
        enum Stage {
            Asking(Reply<bool>),
            Adjusting(Reply<EditorSize>),
            Setting(Reply<()>),
            Measuring(Reply<EditorSize>),
        }
        let connection = Arc::clone(self.connection);
        let plugin = self.plugin;
        let mut stage = Stage::Asking(self.can_resize());
        hosting::from_poll(move |cx| {
            let mut editor = Editor::new(&connection, plugin);
            loop {
                stage = match &mut stage {
                    Stage::Asking(reply) => match ready!(Pin::new(reply).poll(cx)) {
                        Ok(true) => Stage::Adjusting(editor.adjust_size(size)),
                        Ok(false) => Stage::Measuring(editor.size()),
                        Err(error) => return Poll::Ready(Err(error)),
                    },
                    Stage::Adjusting(reply) => match ready!(Pin::new(reply).poll(cx)) {
                        Ok(adjusted) => Stage::Setting(editor.set_size(adjusted)),
                        Err(error) => return Poll::Ready(Err(error)),
                    },
                    Stage::Setting(reply) => match ready!(Pin::new(reply).poll(cx)) {
                        Ok(()) => Stage::Measuring(editor.size()),
                        Err(error) => return Poll::Ready(Err(error)),
                    },
                    Stage::Measuring(reply) => return Pin::new(reply).poll(cx),
                };
            }
        })
    }

    /// Tells the editor that the display's scale changed, for example because your window moved to
    /// another display.
    ///
    /// The plugin may then ask for another size.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] if the editor is not open, `scale` is not a positive number, or
    /// the editor is in its own window, where this happens for you.
    pub fn set_scale(&mut self, scale: f64) -> Reply<()> {
        let ask = Ask::EditorSetScale { scale };
        self.connection.ask_for(self.plugin, ask)
    }

    /// Closes the editor and its window.
    ///
    /// This does nothing if the editor is not open.
    ///
    /// A gesture the editor left open ends with it, whoever closes it: you get a
    /// [`Notice::Edit`](crate::Notice::Edit) with [`EditKind::End`](crate::EditKind::End) for it.
    /// One that was open before the editor opened is left. Formats do not say where a gesture comes
    /// from, so one that a hardware controller or the plugin's own thread began while the window
    /// was open ends too, though its knob may still be held. Values the plugin gives in it
    /// afterwards are still told as edits, until it ends the gesture or begins another.
    ///
    /// # Errors
    ///
    /// The server has ended, which closed the editor too.
    pub fn close(&mut self) -> Reply<()> {
        self.connection.ask_for(self.plugin, Ask::CloseEditor)
    }

    /// Returns whether the editor is open. It never waits.
    ///
    /// It becomes `true` when the reply to [`open_window`](Self::open_window) or
    /// [`open_in`](Self::open_in) has arrived, and `false` when the editor was closed by you, the
    /// user or the plugin, or when the server has ended.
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

/// The id of `parent`, when it is of a window system with windows one process can put inside
/// another's.
fn window_id(parent: &impl HasWindowHandle) -> Result<Parent, Error> {
    let handle = parent
        .window_handle()
        .map_err(|_| no_parent("the window gave no handle"))?;
    parent_from_raw(handle.as_raw())
}

/// The refusal of a parent window.
fn no_parent(why: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, format!("open: {why}"))
}

/// The id of the window of `handle`, as [`window_id`] returns it.
fn parent_from_raw(handle: RawWindowHandle) -> Result<Parent, Error> {
    let system = match handle {
        RawWindowHandle::Xlib(window) => {
            // A `c_ulong`, which is 32 bits wide on some systems and 64 on others.
            return u32::try_from(i128::from(window.window))
                .map(Parent::X11)
                .map_err(|_| no_parent("no X11 window has such an id"));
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

#[cfg(test)]
mod tests {
    use std::num::{NonZeroIsize, NonZeroU32};
    use std::ptr::NonNull;

    use raw_window_handle::{
        AndroidNdkWindowHandle, AppKitWindowHandle, DrmWindowHandle, GbmWindowHandle,
        HaikuWindowHandle, HandleError, OhosNdkWindowHandle, OrbitalWindowHandle,
        UiKitWindowHandle, WaylandWindowHandle, WebCanvasWindowHandle,
        WebOffscreenCanvasWindowHandle, WebWindowHandle, Win32WindowHandle, WinRtWindowHandle,
        WindowHandle, XcbWindowHandle, XlibWindowHandle,
    };

    use super::*;

    /// A window that has no handle now.
    struct Unavailable;

    impl HasWindowHandle for Unavailable {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            Err(HandleError::Unavailable)
        }
    }

    #[test]
    fn a_window_of_windows_or_x11_is_a_parent_by_its_id() {
        let id = NonZeroU32::new(0x0060_0007).unwrap();
        let hwnd = NonZeroIsize::new(0x0001_02a4).unwrap();
        let cases = [
            (
                RawWindowHandle::Xlib(XlibWindowHandle::new(0x0060_0007)),
                Parent::X11(0x0060_0007),
            ),
            (
                RawWindowHandle::Xcb(XcbWindowHandle::new(id)),
                Parent::X11(0x0060_0007),
            ),
            (
                RawWindowHandle::Win32(Win32WindowHandle::new(hwnd)),
                Parent::Win32(0x0001_02a4),
            ),
        ];
        for (handle, parent) in cases {
            assert_eq!(parent_from_raw(handle).ok(), Some(parent), "{handle:?}");
        }
    }

    #[test]
    fn a_window_of_any_other_system_is_no_parent() {
        let pointer = NonNull::dangling();
        let handles = [
            RawWindowHandle::AppKit(AppKitWindowHandle::new(pointer)),
            RawWindowHandle::Wayland(WaylandWindowHandle::new(pointer)),
            RawWindowHandle::UiKit(UiKitWindowHandle::new(pointer)),
            RawWindowHandle::Orbital(OrbitalWindowHandle::new(pointer)),
            RawWindowHandle::OhosNdk(OhosNdkWindowHandle::new(pointer)),
            RawWindowHandle::Drm(DrmWindowHandle::new(1)),
            RawWindowHandle::Gbm(GbmWindowHandle::new(pointer)),
            RawWindowHandle::WinRt(WinRtWindowHandle::new(pointer)),
            RawWindowHandle::Web(WebWindowHandle::new(1)),
            RawWindowHandle::WebCanvas(WebCanvasWindowHandle::new(pointer)),
            RawWindowHandle::WebOffscreenCanvas(WebOffscreenCanvasWindowHandle::new(pointer)),
            RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(pointer)),
            RawWindowHandle::Haiku(HaikuWindowHandle::new(pointer)),
        ];
        for handle in handles {
            let kind = parent_from_raw(handle).err().map(|error| error.kind());
            assert_eq!(kind, Some(ErrorKind::Unsupported), "{handle:?}");
        }
    }

    // `c_ulong` is wider than 32 bits on these systems alone.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn an_x11_id_wider_than_32_bits_is_of_no_window() {
        let handle = RawWindowHandle::Xlib(XlibWindowHandle::new(1 << 32));
        let kind = parent_from_raw(handle).err().map(|error| error.kind());
        assert_eq!(kind, Some(ErrorKind::InvalidInput));
    }

    #[test]
    fn a_window_that_gives_no_handle_cannot_be_opened_in() {
        assert!(!Editor::can_open_in(&Unavailable));
    }
}
