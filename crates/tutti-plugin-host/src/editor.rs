//! The plugin's own window: [`Editor`], and what the formats share of it.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use keyboard_types::{KeyState, KeyboardEvent};
use raw_window_handle::HasWindowHandle;
use tutti_plugin_types::{EditorSize, Error, ErrorKind};
use web_time::Instant;

use crate::format::{Loaded, each_format};
use crate::menu::Menus;
use crate::open_gestures::end_notices;
use crate::{Controller, Plugin};
use tutti_plugin_types::Reply;

thread_local! {
    static IS_DESTROY_DEFERRED: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread is inside [`Editor::defer_destroy`].
#[cfg(feature = "clap")]
pub(crate) fn destroy_is_deferred() -> bool {
    IS_DESTROY_DEFERRED.get()
}

/// The app's answer to a resize the plugin asks for, shared with the binding's host.
pub(crate) type ResizeAnswer = Rc<RefCell<Box<dyn FnMut(EditorSize) -> bool>>>;

/// The answer while no editor is open.
pub(crate) fn no_resize_answer() -> Box<dyn FnMut(EditorSize) -> bool> {
    Box::new(|_| false)
}

/// Drops the app's answer of an editor that did not open.
fn drop_resize_answer(resize: &ResizeAnswer, menus: &Menus) {
    *resize.borrow_mut() = no_resize_answer();
    menus.set_in_window(false);
}

/// Drops the app's answer and the plugin's menu of an editor that a take ended, as
/// [`Editor::close`] does, and says whether there is none now.
fn drop_ended_editor_answer(
    binding: &mut dyn EditorBinding,
    resize: &ResizeAnswer,
    menus: &Menus,
) -> bool {
    let is_ended = !binding.is_open();
    if is_ended {
        *resize.borrow_mut() = no_resize_answer();
        menus.editor_closed();
    }
    is_ended
}

/// What an [`Editor`] is of: the [`Plugin`] or the [`Controller`], which know what its end ends.
pub(crate) trait EditorOwner {
    fn editor_binding(&mut self) -> &mut dyn EditorBinding;

    /// An editor is about to be opened: a gesture open now is not of it.
    fn note_editor_opening(&mut self);

    /// An editor has ended: the gestures it may have left open are ended.
    fn end_editor_gestures(&mut self);
}

impl EditorOwner for Plugin {
    fn editor_binding(&mut self) -> &mut dyn EditorBinding {
        each_format!(&mut self.loaded, Loaded(plugin) => plugin as &mut dyn EditorBinding)
    }

    fn note_editor_opening(&mut self) {
        self.take_in(false);
        self.carried.gestures.editor_opens();
    }

    fn end_editor_gestures(&mut self) {
        // What the plugin said up to its end first, its own ends among it.
        self.take_in(false);
        let ids = self.carried.gestures.end_editor();
        self.edits.notices.extend(end_notices(&ids));
    }
}

impl EditorOwner for Controller {
    fn editor_binding(&mut self) -> &mut dyn EditorBinding {
        self.binding.editor()
    }

    fn note_editor_opening(&mut self) {
        self.collect_edits();
        self.inner.gestures.editor_opens();
    }

    fn end_editor_gestures(&mut self) {
        // What the plugin said up to its end first, its own ends among it.
        self.collect_edits();
        let ids = self.inner.gestures.end_editor();
        self.binding.end_gestures(&ids);
        self.inner.edits.extend(end_notices(&ids));
    }
}

/// What an open tells the app before the editor is put in its window.
pub(crate) type BeforeAttach = Box<dyn FnMut(EditorSize, bool)>;

/// How far an [`EditorBinding::open`] got.
pub(crate) enum OpenProgress {
    /// The editor is in the window.
    Open,
    /// The plugin makes the editor while the event loop runs. The answer is the size it has in the
    /// window.
    Opening(Reply<EditorSize>),
}

/// What a format does for an [`Editor`]. Each call that needs an open editor refuses without one.
pub(crate) trait EditorBinding {
    /// Whether the plugin has an editor for this window system.
    fn has_editor(&mut self) -> bool;

    /// Whether an editor is in a window, or on its way there.
    fn is_open(&mut self) -> bool;

    /// The steps of the last open that went on while the event loop ran, in words; `None` for a
    /// format whose opens never do.
    fn open_trace(&mut self) -> Option<String> {
        None
    }

    /// When an open on its way is to be looked at although nothing wakes it; `None` when a wake
    /// is all it waits for.
    fn look_again_at(&mut self) -> Option<Instant> {
        None
    }

    /// How often the last open asked the plugin for its editor while the event loop ran; 0 for a
    /// format whose opens never do.
    fn request_count(&mut self) -> u32 {
        0
    }

    /// Makes the editor in `parent`; a failure leaves none. `sized` is called before the editor is
    /// put in the window, with the size the plugin would have and whether it resizes; a plugin that
    /// gives no size there is not an error.
    fn open(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        scale: f64,
        sized: Option<BeforeAttach>,
    ) -> Result<OpenProgress, Error>;

    /// Tells an attached editor it has the keyboard focus, or has lost it.
    fn set_focused(&mut self, _focused: bool) {}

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

/// A plugin's own window, shown inside a window of your app.
///
/// To show it:
///
/// 1. Create a window in your app.
/// 2. Call [`open_in`](Self::open_in) with that window.
/// 3. Make your window as large as the size it answers, and show it.
///
/// The editor then needs your app's event loop to run:
///
/// - On Windows and macOS, run the platform's normal event loop on the main thread.
/// - On Linux, also serve the plugin's [`run_loop`](Plugin::run_loop). Most plugin windows stay
///   blank without it.
///
/// The editor stays open when you activate or deactivate the plugin, and closes when the plugin is
/// closed or dropped.
///
/// # Resizing
///
/// When your user drags the window, ask the plugin which size it would use with
/// [`adjust_size`](Self::adjust_size), then apply that with [`set_size`](Self::set_size). When the
/// plugin itself wants another size, it calls the closure you gave to `open_in`. An Audio Unit's
/// view changes its size itself, and tells you with
/// [`Notice::EditorResize`](crate::Notice::EditorResize).
///
/// # Examples
///
/// Open the editor in a window of yours:
///
/// ```no_run
/// use std::rc::Rc;
///
/// use tutti_plugin_host::{EditorSize, Plugin};
/// use tutti_plugin_host::raw_window_handle::HasWindowHandle;
///
/// # fn resize_window(_: EditorSize) -> bool { true }
/// fn show<W: HasWindowHandle + 'static>(
///     plugin: &mut Plugin,
///     window: &Rc<W>,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     let mut editor = plugin.editor().ok_or("this plugin has no window")?;
///     // At a scale of 1.0. The closure runs when the plugin asks for another size.
///     let size = editor.open_in(Rc::clone(window), 1.0, |size| resize_window(size)).try_wait()?;
///     resize_window(size);
///     Ok(())
/// }
/// ```
///
/// Then pass on what happens to your window:
///
/// ```no_run
/// use tutti_plugin_host::keyboard_types::KeyboardEvent;
/// use tutti_plugin_host::{Editor, EditorSize};
///
/// /// Your user dragged the window to 800 by 600. Returns the size to give it.
/// fn resized(editor: &mut Editor<'_>) -> Result<EditorSize, tutti_plugin_host::Error> {
///     if !editor.can_resize() {
///         return editor.size();
///     }
///     // The plugin may want other sides, for example to keep its shape.
///     let size = editor.adjust_size(EditorSize::new(800, 600))?;
///     editor.set_size(size)?;
///     Ok(size)
/// }
///
/// /// Returns whether your app should act on the key itself.
/// fn key_pressed(editor: &mut Editor<'_>, key: &KeyboardEvent) -> bool {
///     !editor.key(key)
/// }
///
/// fn focus_lost(editor: &mut Editor<'_>) {
///     editor.set_focused(false);
/// }
/// ```
///
/// # Details
///
/// - Send keys and focus changes your window receives to the plugin with [`key`](Self::key) and
///   [`set_focused`](Self::set_focused).
/// - Floating windows and the mouse wheel are [format-specific](crate::limits).
/// - On X11, set an error handler that returns (`XSetErrorHandler`), as GTK and Qt do. Many plugins
///   cause X11 errors when they open, and Xlib's own handler ends your app.
pub struct Editor<'a> {
    owner: &'a mut dyn EditorOwner,
    resize: ResizeAnswer,
    menus: Menus,
}

impl fmt::Debug for Editor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Editor").finish_non_exhaustive()
    }
}

impl<'a> Editor<'a> {
    fn new(
        owner: &'a mut dyn EditorOwner,
        resize: ResizeAnswer,
        menus: Menus,
    ) -> Option<Editor<'a>> {
        owner.editor_binding().has_editor().then_some(Editor {
            owner,
            resize,
            menus,
        })
    }

    /// Opens the editor inside `parent` and shows it. The [`Reply`] holds its size: make your
    /// window that large.
    ///
    /// A CLAP or VST 3 plugin's editor is open when this returns. An Audio Unit makes its view
    /// while your event loop runs, and `parent` is given to it then. Drop the reply, or
    /// [close](Self::close) the editor, to give up on it.
    ///
    /// `parent` is kept until the plugin no longer uses it. If your app needs the window too, pass
    /// an `Rc` of it.
    ///
    /// `scale` is the scale of the display, where `2.0` means 200%. It is ignored on macOS, which
    /// does its own scaling, and by plugins that do not support it.
    ///
    /// `resize` is called on the main thread when the plugin wants another size. Resize your window
    /// and return `true`, or return `false` to refuse. Do not call the plugin from inside it.
    ///
    /// # Errors
    ///
    /// A failed call opens nothing. An editor that was already open stays open.
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is already open, `scale` is not a positive number,
    ///   or `parent` is not a window of this platform.
    /// - [`ErrorKind::Refused`]: the plugin could not open its editor, or does not say how large it
    ///   is. A plugin can also fail with another kind.
    /// - [`ErrorKind::Malformed`]: the plugin gives an impossible size.
    ///
    /// # Details
    ///
    /// If the plugin asks for another size from a thread other than the main one, you get
    /// [`Notice::EditorResize`](crate::Notice::EditorResize) instead of a call to `resize`.
    ///
    /// macOS leaves some requests for the view of an Audio Unit in another process unanswered, and
    /// answers the next one with an empty view. The unit is then asked again, and no empty view is
    /// put in your window. Nothing wakes your app for that, and the asking has no end of its own:
    /// keep looking at the reply, and give it up after as long as you see fit.
    ///
    /// For an Audio Unit in another process, your app must have its `NSApplication` before it
    /// opens the editor. This crate makes none: without one the open fails with
    /// [`ErrorKind::Refused`](crate::ErrorKind::Refused).
    pub fn open_in(
        &mut self,
        parent: impl HasWindowHandle + 'static,
        scale: f64,
        resize: impl FnMut(EditorSize) -> bool + 'static,
    ) -> Reply<EditorSize> {
        match self.open_with(Box::new(parent), scale, Box::new(resize), None) {
            Ok(OpenProgress::Open) => Reply::ready(self.size().inspect_err(|_| self.close())),
            Ok(OpenProgress::Opening(reply)) => reply,
            Err(error) => Reply::ready(Err(error)),
        }
    }

    fn open_with(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        scale: f64,
        resize: Box<dyn FnMut(EditorSize) -> bool>,
        sized: Option<BeforeAttach>,
    ) -> Result<OpenProgress, Error> {
        check_scale("open", scale)?;
        if self.is_open() {
            // The binding refuses it; the open editor keeps its answer.
            return self.binding().open(parent, scale, sized);
        }
        self.owner.note_editor_opening();
        *self.resize.borrow_mut() = resize;
        // Before the plugin is called: it may ask for a menu from inside.
        self.menus.set_in_window(true);
        match self.binding().open(parent, scale, sized) {
            Ok(OpenProgress::Open) => Ok(OpenProgress::Open),
            Ok(OpenProgress::Opening(reply)) => {
                let (resize, menus) = (Rc::clone(&self.resize), self.menus.clone());
                Ok(OpenProgress::Opening(crate::reply::then_on_this_thread(
                    reply,
                    move |opened| {
                        // An editor closed on its way is `Gone`: the close put these back, and another may be open now.
                        opened.inspect_err(|error| {
                            if error.kind() != ErrorKind::Gone {
                                drop_resize_answer(&resize, &menus);
                            }
                        })
                    },
                )))
            }
            Err(error) => {
                drop_resize_answer(&self.resize, &self.menus);
                Err(error)
            }
        }
    }

    /// Opens the editor in a window that you size to the editor before it is put inside.
    ///
    /// This is [`open_in`](Self::open_in) with one more step: `sized` is called with the size the
    /// plugin's editor has and whether your user may [resize](Self::can_resize) it, before the
    /// editor is put in `parent`. Give your window that size then. `sized` is not called for a
    /// plugin that has no size before it is in a window; read [`size`](Self::size) after the call
    /// instead.
    ///
    /// # Errors
    ///
    /// The same as [`open_in`](Self::open_in), and [`ErrorKind::Malformed`] if the plugin gives an
    /// impossible size.
    ///
    /// # Format details
    ///
    /// A CLAP plugin is asked for its size after the scale, as `gui.h` orders it. A VST 3 plugin is
    /// asked before, as the SDK's sample host does.
    pub fn open_sized(
        &mut self,
        parent: impl HasWindowHandle + 'static,
        scale: f64,
        resize: impl FnMut(EditorSize) -> bool + 'static,
        sized: impl FnMut(EditorSize, bool) + 'static,
    ) -> Reply<()> {
        let sized: BeforeAttach = Box::new(sized);
        match self.open_with(Box::new(parent), scale, Box::new(resize), Some(sized)) {
            Ok(OpenProgress::Open) => Reply::ready(Ok(())),
            Ok(OpenProgress::Opening(reply)) => {
                crate::reply::then_on_this_thread(reply, |opened| opened.map(drop))
            }
            Err(error) => Reply::ready(Err(error)),
        }
    }

    /// Tells the editor that its window gained or lost the keyboard focus.
    ///
    /// Only VST 3 plugins are told. This does nothing if the editor is not open.
    ///
    /// See [`Editor`] for an example.
    pub fn set_focused(&mut self, focused: bool) {
        self.binding().set_focused(focused);
    }

    /// Sends the editor a key that was pressed or released in your window.
    ///
    /// Returns `true` if the plugin used the key; your app should then ignore it. Only VST 3
    /// plugins receive keys this way, so this returns `false` for a CLAP plugin or an Audio Unit,
    /// for a key VST 3 does not know, and if the editor is not open.
    ///
    /// See [`Editor`] for an example.
    pub fn key(&mut self, event: &KeyboardEvent) -> bool {
        self.binding().key(event, event.state == KeyState::Down)
    }

    /// The steps of the last open that went on while the event loop ran, in words, for a server
    /// to say what an open it gave up on had got to.
    #[doc(hidden)]
    pub fn open_trace(&mut self) -> Option<String> {
        self.binding().open_trace()
    }

    /// When to look at the reply of an open on its way although nothing wakes it, for a server
    /// that sleeps between wakes.
    #[doc(hidden)]
    pub fn look_again_at(&mut self) -> Option<Instant> {
        self.binding().look_again_at()
    }

    /// How often the last open asked the plugin for its editor, for a server's trials to count.
    #[doc(hidden)]
    pub fn request_count(&mut self) -> u32 {
        self.binding().request_count()
    }

    /// Returns whether the editor is open.
    pub fn is_open(&mut self) -> bool {
        self.binding().is_open()
    }

    /// Returns the size of the editor. Make your window this large.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is not open.
    /// - [`ErrorKind::Refused`]: the plugin does not say how large it is.
    /// - [`ErrorKind::Malformed`]: the plugin gives an impossible size.
    pub fn size(&mut self) -> Result<EditorSize, Error> {
        self.binding().size()
    }

    /// Changes the size of the editor, after your window was resized.
    ///
    /// Use [`adjust_size`](Self::adjust_size) first to find a size the plugin supports.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidInput`]: the editor is not open, or `size` is larger than `i32::MAX`.
    /// - [`ErrorKind::Refused`]: the plugin does not accept the size.
    ///
    /// See [`Editor`] for an example.
    pub fn set_size(&mut self, size: EditorSize) -> Result<(), Error> {
        check_size("set_size", size)?;
        self.binding().set_size(size)
    }

    /// Returns whether your user may resize the window. This is `false` if the editor is not open.
    pub fn can_resize(&mut self) -> bool {
        self.binding().can_resize()
    }

    /// Returns the size the plugin would use if you asked for `size`, without changing anything.
    ///
    /// # Errors
    ///
    /// The same as [`size`](Self::size) and [`set_size`](Self::set_size).
    ///
    /// See [`Editor`] for an example.
    pub fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error> {
        check_size("adjust_size", size)?;
        self.binding().adjust_size(size)
    }

    /// Tells the editor that the display's scale changed, for example because your window moved to
    /// another display.
    ///
    /// The plugin may then ask for another size.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] if the editor is not open or `scale` is not a positive number.
    pub fn set_scale(&mut self, scale: f64) -> Result<(), Error> {
        check_scale("set_scale", scale)?;
        self.binding().set_scale(scale)
    }

    /// Runs `body`, during which no editor is destroyed on this thread.
    ///
    /// A plugin can report that its window is gone, and
    /// [`take_notices`](crate::Controller::take_notices) then destroys the editor. That must not
    /// happen while a menu or dialog of the plugin's own is running its event loop on this thread,
    /// because the plugin's code is then still on the stack. Wrap the calls you make from such a
    /// loop in this.
    ///
    /// An editor the plugin reported gone is then left open, and you
    /// [close](Self::close) it when you get [`Notice::EditorClosed`](crate::Notice::EditorClosed).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Editor, Plugin};
    ///
    /// # fn from_inside_a_menu(plugin: &mut Plugin) {
    /// let notices = Editor::defer_destroy(|| plugin.take_notices());
    /// # let _ = notices;
    /// # }
    /// ```
    pub fn defer_destroy<R>(body: impl FnOnce() -> R) -> R {
        /// Puts back what was there, also past a panic.
        struct DeferDestroyReset(bool);

        impl Drop for DeferDestroyReset {
            fn drop(&mut self) {
                IS_DESTROY_DEFERRED.set(self.0);
            }
        }

        let _restore = DeferDestroyReset(IS_DESTROY_DEFERRED.replace(true));
        body()
    }

    /// Closes the editor. You can then destroy your window.
    ///
    /// The context menu the plugin asked for, if any, is gone with it. This does nothing if the
    /// editor is not open.
    ///
    /// A gesture the editor left open ends with it: [`take_notices`](crate::Controller::take_notices)
    /// gives an [`EditKind::End`](crate::EditKind::End) for it, and
    /// [`in_gesture`](crate::Processor::in_gesture) is false. The plugin's own end of it, if one
    /// comes later, is not told again. Formats do not say whether a gesture is from the window or
    /// from elsewhere, such as a hardware controller: only one that was open before the editor
    /// opened is left. So a gesture that a hardware controller or the plugin's own thread began
    /// while the window was open ends with the editor, though its knob may still be held. Values
    /// the plugin gives in it afterwards are still told as edits, until it ends the gesture or
    /// begins another. The same goes for an editor that a take of the notices ends because the
    /// plugin says its window is destroyed.
    pub fn close(&mut self) {
        let was_open = self.is_open();
        if was_open {
            self.menus.editor_closed();
        }
        self.binding().close();
        *self.resize.borrow_mut() = no_resize_answer();
        if was_open {
            self.owner.end_editor_gestures();
        }
    }

    fn binding(&mut self) -> &mut dyn EditorBinding {
        self.owner.editor_binding()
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

/// Asks the app whether its window takes the size the plugin wants. No size, or an app already
/// answering, is no.
pub(crate) fn answer(resize: &ResizeAnswer, width: i64, height: i64) -> bool {
    editor_size(width, height)
        .is_some_and(|size| resize.try_borrow_mut().is_ok_and(|mut resize| resize(size)))
}

/// What a call that needs an open editor answers without one.
pub(crate) fn editor_not_open_error(call: &str) -> Error {
    Error::new(
        ErrorKind::InvalidInput,
        format!("{call}: no editor is open"),
    )
}

impl Plugin {
    /// Drops the app's answer when no editor is open any more.
    pub(crate) fn drop_answer_if_editor_closed(&mut self) {
        let binding =
            each_format!(&mut self.loaded, Loaded(plugin) => plugin as &mut dyn EditorBinding);
        if drop_ended_editor_answer(binding, &self.resize, &self.menus) {
            self.end_editor_gestures();
        }
    }

    /// Returns the plugin's editor, or `None` if the plugin has no window for this platform.
    ///
    /// The editor is not open yet: call [`Editor::open_in`].
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        let (resize, menus) = (Rc::clone(&self.resize), self.menus.clone());
        Editor::new(self, resize, menus)
    }
}

impl Controller {
    /// Drops the app's answer when no editor is open any more.
    pub(crate) fn drop_answer_if_editor_closed(&mut self) {
        if drop_ended_editor_answer(self.binding.editor(), &self.resize, &self.inner.menus) {
            self.end_editor_gestures();
        }
    }

    /// Returns the plugin's editor, like [`Plugin::editor`].
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        let (resize, menus) = (Rc::clone(&self.resize), self.inner.menus.clone());
        Editor::new(self, resize, menus)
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
        let resize: ResizeAnswer = Rc::new(RefCell::new(Box::new(move |_| {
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
        let resize: ResizeAnswer = Rc::new(RefCell::new(no_resize_answer()));
        let asked = Rc::new(Cell::new(0));
        let (again, count) = (Rc::clone(&resize), Rc::clone(&asked));
        *resize.borrow_mut() = Box::new(move |_| {
            count.set(count.get() + 1);
            assert!(!answer(&again, 2, 2));
            true
        });
        assert!(answer(&resize, 1, 1));
        assert_eq!(asked.get(), 1);
        *resize.borrow_mut() = no_resize_answer();
    }
}
