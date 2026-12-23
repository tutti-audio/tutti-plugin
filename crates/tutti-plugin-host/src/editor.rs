//! The plugin's own window: [`Editor`], and what the two formats share of it.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use keyboard_types::{KeyState, KeyboardEvent};
use raw_window_handle::HasWindowHandle;
use tutti_plugin_types::{EditorSize, Error, ErrorKind};

use crate::format::{Loaded, each_format};
use crate::{Controller, Plugin};

thread_local! {
    static KEPT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `body`, in which no editor is ended on this thread: one the plugin says it has destroyed (CLAP `gui.closed`)
/// is left for [`Editor::close`], which the caller then owes it on [`Notice::EditorClosed`]. For calls made while a
/// loop of a plugin's own may be on the stack, from inside a menu or a dialog of its, where nothing of it may end.
///
/// Without this the take that gives the notice ends such an editor itself.
///
/// [`Notice::EditorClosed`]: tutti_plugin_types::Notice::EditorClosed
///
/// ```
/// use tutti_plugin_host::editor_window::keeping_editors;
/// # fn with(plugin: &mut tutti_plugin_host::Plugin) {
/// let notices = keeping_editors(|| plugin.take_notices());
/// # let _ = notices;
/// # }
/// ```
pub fn keeping_editors<R>(body: impl FnOnce() -> R) -> R {
    /// Puts back what was there, also past a panic.
    struct Restore(bool);

    impl Drop for Restore {
        fn drop(&mut self) {
            KEPT.set(self.0);
        }
    }

    let _restore = Restore(KEPT.replace(true));
    body()
}

/// Whether this thread is inside [`keeping_editors`].
#[cfg(feature = "clap")]
pub(crate) fn editors_kept() -> bool {
    KEPT.get()
}

/// The app's answer to a resize the plugin asks for, shared with the binding's host.
pub(crate) type Resize = Rc<RefCell<Box<dyn FnMut(EditorSize) -> bool>>>;

/// The answer while no editor is open.
pub(crate) fn no_answer() -> Box<dyn FnMut(EditorSize) -> bool> {
    Box::new(|_| false)
}

/// Drops the app's answer of an editor that a take ended, as [`Editor::close`] does.
fn forget_ended(binding: &mut dyn EditorBinding, resize: &Resize) {
    if !binding.is_open() {
        *resize.borrow_mut() = no_answer();
    }
}

/// What an open tells the app before the editor is put in its window.
pub(crate) type BeforeAttach<'a> = &'a mut dyn FnMut(EditorSize, bool);

/// What a format does for an [`Editor`]. Each call that needs an open editor refuses without one.
pub(crate) trait EditorBinding {
    /// Whether the plugin has an editor for this window system.
    fn available(&mut self) -> bool;

    fn is_open(&mut self) -> bool;

    /// Makes the editor in `parent`; a failure leaves none. `sized` is called before the editor is put in the window,
    /// with the size the plugin would have and whether it resizes; a plugin that gives no size there is not an error.
    fn open(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        scale: f64,
        sized: Option<BeforeAttach<'_>>,
    ) -> Result<(), Error>;

    /// Tells an attached editor it has the keyboard focus, or has lost it.
    fn focus(&mut self, _focused: bool) {}

    /// Gives an attached editor a key press or release; true when the plugin handled it.
    fn key(&mut self, _event: &KeyboardEvent, _down: bool) -> bool {
        false
    }

    fn size(&mut self) -> Result<EditorSize, Error>;

    /// `size` has sides that fit an `i32`.
    fn set_size(&mut self, size: EditorSize) -> Result<(), Error>;

    fn can_resize(&mut self) -> bool;

    /// `size` has sides that fit an `i32`.
    fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error>;

    /// `scale` is a positive, normal number.
    fn set_scale(&mut self, scale: f64) -> Result<(), Error>;

    fn close(&mut self);
}

/// A plugin's editor: the window the plugin draws, inside a window of the app's.
///
/// The app makes its window, [opens](Self::open_in) the editor in it, sizes the window to [`size`](Self::size) and then
/// shows it. It resizes through [`adjust_size`](Self::adjust_size) and [`set_size`](Self::set_size) as its user drags,
/// and answers the plugin's own requests in the closure it opened the editor with. Closing or
/// dropping the plugin ends an open editor first; activating and deactivating keep it.
///
/// Keys and focus are forwarded with [`key`](Self::key) and [`focus`](Self::focus). What only one format has is reached
/// through `as_clap` (floating windows: `gui().create(None, Embedding::Floating)`) and `as_vst3` (the wheel:
/// `gui().wheel`).
///
/// A plugin draws and reads its window from its timers and file descriptors, above all on Linux: while the editor is
/// open the app serves them through [`run_loop`](Plugin::run_loop) from its main loop, or most plugins' windows stay
/// blank. [`RunLoop`](crate::RunLoop) shows the loop. On Windows and macOS the app also runs the platform's own event
/// loop on the main thread (Win32 messages, the Cocoa run loop), which the window is drawn and clicked through.
/// On X11 the process needs an `XSetErrorHandler` that returns, as GTK and Qt set one: Xlib's own ends the
/// process at an error, and many plugins make some as they open.
pub struct Editor<'a> {
    binding: &'a mut dyn EditorBinding,
    resize: &'a Resize,
}

impl fmt::Debug for Editor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Editor").finish_non_exhaustive()
    }
}

impl<'a> Editor<'a> {
    fn new(binding: &'a mut dyn EditorBinding, resize: &'a Resize) -> Option<Editor<'a>> {
        binding.available().then_some(Editor { binding, resize })
    }

    /// Makes the editor in `parent`, at `scale` (`2.0` being 200%), and shows it. The window object is kept until the
    /// plugin no longer has its handle.
    ///
    /// `resize` answers the sizes the plugin asks for while the editor is open: it runs on the main thread, inside the
    /// plugin's call, and answers true when the app's window took the size. It must not call the plugin; a request made
    /// while it runs is answered false. One asked for from another thread does not reach it and is
    /// [`Notice::EditorResize`](tutti_plugin_types::Notice::EditorResize).
    ///
    /// The scale is told where the format wants it: not on macOS, whose sizes are logical. A plugin that does not take a
    /// scale is not an error.
    ///
    /// # Errors
    ///
    /// Nothing of the editor is left after an error, and the reason says `open: `.
    ///
    /// - [`ErrorKind::InvalidInput`], and the plugin is not called: the editor is open already, or `scale` is not a
    ///   positive normal number. Also a window that gives no handle or one of another window system.
    /// - [`ErrorKind::Refused`], or the binding's kind: the plugin did not make or attach its editor.
    pub fn open_in(
        &mut self,
        parent: impl HasWindowHandle + 'static,
        scale: f64,
        resize: impl FnMut(EditorSize) -> bool + 'static,
    ) -> Result<(), Error> {
        self.open_with(Box::new(parent), scale, Box::new(resize), None)
    }

    fn open_with(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        scale: f64,
        resize: Box<dyn FnMut(EditorSize) -> bool>,
        sized: Option<BeforeAttach<'_>>,
    ) -> Result<(), Error> {
        check_scale("open", scale)?;
        if self.binding.is_open() {
            // The binding refuses it; the open editor keeps its answer.
            return self.binding.open(parent, scale, sized);
        }
        *self.resize.borrow_mut() = resize;
        let opened = self.binding.open(parent, scale, sized);
        if opened.is_err() {
            *self.resize.borrow_mut() = no_answer();
        }
        opened
    }

    /// [`open`](Self::open_in), for an app whose window is not yet the editor's size. `sized` is called with the size the
    /// plugin would have and whether it [resizes](Self::can_resize), after the scale and before the editor is put in
    /// the window: the app gives its window that size then, as `gui.h` and the SDK's sample host order it. A VST 3
    /// plugin is asked before the scale, as that sample does. It is not called for a plugin that gives no size before
    /// it is in a window; the app then reads [`size`](Self::size) after the open.
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open_in), and [`ErrorKind::Malformed`] for a size the plugin gives that is no size.
    pub(crate) fn open_sized(
        &mut self,
        parent: impl HasWindowHandle + 'static,
        scale: f64,
        resize: impl FnMut(EditorSize) -> bool + 'static,
        mut sized: impl FnMut(EditorSize, bool),
    ) -> Result<(), Error> {
        self.open_with(Box::new(parent), scale, Box::new(resize), Some(&mut sized))
    }

    /// Tells the editor its window has the keyboard focus, or has lost it (VST 3 `IPlugView::onFocus`). CLAP has no
    /// such call, and nothing happens without an open editor.
    pub fn focus(&mut self, focused: bool) {
        self.binding.focus(focused);
    }

    /// Gives the editor a key the app's window received, pressed or released as `event.state` says (VST 3
    /// `onKeyDown` and `onKeyUp`, `iplugview.h`: the view receives keyboard events from the host). True when the plugin
    /// handled it, and the app then does nothing with it. False for CLAP, which has no such call, without an open
    /// editor, and for a key the format cannot carry.
    pub fn key(&mut self, event: &KeyboardEvent) -> bool {
        self.binding.key(event, event.state == KeyState::Down)
    }

    /// Whether the editor is open.
    pub fn is_open(&mut self) -> bool {
        self.binding.is_open()
    }

    /// The size of the editor.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] without an open editor, [`ErrorKind::Malformed`] for a side the plugin gives that is
    /// negative or past `i32::MAX`, and [`ErrorKind::Refused`] when it gives none.
    pub fn size(&mut self) -> Result<EditorSize, Error> {
        self.binding.size()
    }

    /// Tells the editor its new size: the app has resized its window.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] without an open editor or for a side past `i32::MAX`; [`ErrorKind::Refused`] when
    /// the plugin does not take the size.
    pub fn set_size(&mut self, size: EditorSize) -> Result<(), Error> {
        check_size("set_size", size)?;
        self.binding.set_size(size)
    }

    /// Whether the app's user may resize the window; false without an open editor.
    pub fn can_resize(&mut self) -> bool {
        self.binding.can_resize()
    }

    /// The size the plugin would have for `size`; the editor's size does not change.
    ///
    /// # Errors
    ///
    /// As [`size`](Self::size) and [`set_size`](Self::set_size).
    pub fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error> {
        check_size("adjust_size", size)?;
        self.binding.adjust_size(size)
    }

    /// Tells the editor a new scale, as [`open`](Self::open_in) does: the app's window moved to a display of another one.
    /// The plugin may then ask for another size.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] without an open editor or for a `scale` that is not a positive normal number.
    pub fn set_scale(&mut self, scale: f64) -> Result<(), Error> {
        check_scale("set_scale", scale)?;
        self.binding.set_scale(scale)
    }

    /// Ends the editor, after which the app may destroy its window. Nothing happens when it is not open.
    ///
    /// A size or a close the plugin told of this editor and the app has not taken is in no later take.
    pub fn close(&mut self) {
        self.binding.close();
        *self.resize.borrow_mut() = no_answer();
    }
}

fn check_scale(call: &str, scale: f64) -> Result<(), Error> {
    if dpi::validate_scale_factor(scale) {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::InvalidInput,
            format!("{call}: the scale {scale} is not a positive normal number"),
        ))
    }
}

/// An app's size has sides that fit an `i32`, as a format's sizes do.
fn check_size(call: &str, size: EditorSize) -> Result<(), Error> {
    if editor_size(size.width.into(), size.height.into()).is_some() {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::InvalidInput,
            format!("{call}: a side of {size:?} is past i32::MAX"),
        ))
    }
}

/// The size with these sides, when both are in `0..=i32::MAX`.
pub(crate) fn editor_size(width: i64, height: i64) -> Option<EditorSize> {
    let side = |n: i64| u32::try_from(n).ok().filter(|&n| i32::try_from(n).is_ok());
    Some(EditorSize::new(side(width)?, side(height)?))
}

/// A size the plugin gave.
pub(crate) fn plugin_size(call: &str, width: i64, height: i64) -> Result<EditorSize, Error> {
    editor_size(width, height).ok_or_else(|| {
        Error::new(
            ErrorKind::Malformed,
            format!("{call}: the plugin's editor is {width} by {height}"),
        )
    })
}

/// Asks the app whether its window takes the size the plugin wants. No size, or an app already answering, is no.
pub(crate) fn answer(resize: &Resize, width: i64, height: i64) -> bool {
    editor_size(width, height)
        .is_some_and(|size| resize.try_borrow_mut().is_ok_and(|mut resize| resize(size)))
}

/// What a call that needs an open editor answers without one.
pub(crate) fn not_open(call: &str) -> Error {
    Error::new(
        ErrorKind::InvalidInput,
        format!("{call}: no editor is open"),
    )
}

impl Plugin {
    /// Drops the app's answer when no editor is open any more.
    pub(crate) fn forget_ended_editor(&mut self) {
        each_format!(&mut self.loaded, Loaded(plugin) => forget_ended(plugin, &self.resize));
    }

    /// The plugin's editor: `None` for a plugin with no editor for this window system (CLAP: none embedded in this platform's window; VST 3: no view, or none of
    /// this platform type).
    ///
    /// A VST 3 plugin says whether it has an editor only by making its view, so the first call makes it and
    /// [`Editor::open_in`] attaches that one.
    ///
    /// What the plugin tells an inactive plugin's host of its editor is in the first
    /// [`take_notices`](Controller::take_notices) after it is activated.
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        each_format!(&mut self.loaded, Loaded(plugin) => Editor::new(plugin, &self.resize))
    }
}

impl Controller {
    /// Drops the app's answer when no editor is open any more.
    pub(crate) fn forget_ended_editor(&mut self) {
        forget_ended(self.binding.editor(), &self.resize);
    }

    /// The editor of the active plugin, as [`Plugin::editor`].
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        Editor::new(self.binding.editor(), &self.resize)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn a_resize_to_no_size_is_refused_without_asking_the_app() {
        let asked = Rc::new(Cell::new(0));
        let count = Rc::clone(&asked);
        let resize: Resize = Rc::new(RefCell::new(Box::new(move |_| {
            count.set(count.get() + 1);
            true
        })));
        let largest = i64::from(i32::MAX);
        for (width, height) in [(largest + 1, 1), (1, largest + 1), (-1, 1), (1, -1)] {
            assert!(!answer(&resize, width, height), "{width} by {height}");
        }
        assert_eq!(asked.get(), 0);
        assert!(answer(&resize, largest, 0));
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_resize_during_the_answer_is_refused_without_asking_the_app_again() {
        let resize: Resize = Rc::new(RefCell::new(no_answer()));
        let asked = Rc::new(Cell::new(0));
        let (again, count) = (Rc::clone(&resize), Rc::clone(&asked));
        *resize.borrow_mut() = Box::new(move |_| {
            count.set(count.get() + 1);
            assert!(!answer(&again, 2, 2));
            true
        });
        assert!(answer(&resize, 1, 1));
        assert_eq!(asked.get(), 1);
        *resize.borrow_mut() = no_answer();
    }
}
