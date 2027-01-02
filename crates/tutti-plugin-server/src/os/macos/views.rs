//! Editors inside views of the app's, for the server in the app's process.
//!
//! An open asks for a view by a number. The view is retained while the app's handle is borrowed
//! ([`keep`]), so that what is served later on the run loop is never a freed one. It is kept for
//! one connection until the open takes it or the connection ends, and let go of on the main thread.
//!
//! An editor goes into a container of the server's, which is a subview of the app's view at its
//! top left and as large as the unit's view. The container follows its window: one that is closing
//! closes the editor.
//!
//! An editor in a window of its own is in a panel of the app's ([`window`](super::window)), whose
//! events are queued here with the containers'.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass as _, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSResponder, NSTextView, NSView, NSViewController, NSWindow,
    NSWindowDidUpdateNotification, NSWindowWillCloseNotification,
};
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize,
};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use tutti_plugin_client::Progress;
use tutti_plugin_host::EditorSize;
use tutti_plugin_types::{Error, ErrorKind};

use crate::os::macos::window::{Window, Windows, application_there_is, next_id};
use crate::os::unix::Waker;
use crate::os::{Event, WindowId};

/// The largest side given to a container.
const SIDE: u32 = 32767;

/// The views kept, and the connections they may be kept for.
#[derive(Default)]
struct Table {
    connections: Vec<Progress>,
    views: Vec<Kept>,
    last_number: u64,
}

struct Kept {
    number: u64,
    connection: Progress,
    view: Retained<NSView>,
}

thread_local! {
    /// The main thread's. It is never borrowed while AppKit is called: a view's release may run the
    /// app's code, which may open an editor.
    static TABLE: RefCell<Table> = RefCell::default();
    /// The views of units, and their controllers, of editors closed in this turn.
    static CLOSED: RefCell<Vec<Retained<NSResponder>>> = const { RefCell::new(Vec::new()) };
}

/// Lets views be kept for `connection`.
pub(crate) fn add_connection(connection: Progress) {
    TABLE.with_borrow_mut(|table| table.connections.push(connection));
}

/// Lets go of what is kept for `connection`, for which no view is kept from now on.
pub(crate) fn end_connection(connection: &Progress) {
    let ended: Vec<Kept> = TABLE.with_borrow_mut(|table| {
        table.connections.retain(|other| !other.is_same(connection));
        let (ended, kept) = std::mem::take(&mut table.views)
            .into_iter()
            .partition(|kept| kept.connection.is_same(connection));
        table.views = kept;
        ended
    });
    drop(ended);
}

/// Retains the view of `window` for `connection` and returns its number. The marker says that this
/// is the main thread, which AppKit's handles are for.
pub(crate) fn keep(
    window: WindowHandle<'_>,
    connection: &Progress,
    _: tutti_plugin_host::MainThreadMarker,
) -> Result<u64, Error> {
    // Before the view is looked at: a program with no application has no window for it to be in.
    require_application()?;
    let invalid = |why: &str| Error::new(ErrorKind::InvalidInput, format!("open: {why}"));
    let RawWindowHandle::AppKit(handle) = window.as_raw() else {
        return Err(invalid("the window has no AppKit view"));
    };
    // SAFETY: a borrowed handle of AppKit's holds a valid pointer to an `NSView`, and this is the
    // main thread.
    let view = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
        .ok_or_else(|| invalid("the window has no AppKit view"))?;
    if view.window().is_none() {
        return Err(invalid("the view is in no window"));
    }
    TABLE.with_borrow_mut(|table| {
        if !table
            .connections
            .iter()
            .any(|other| other.is_same(connection))
        {
            let what = "open: the connection has ended";
            return Err(Error::new(ErrorKind::Gone, what));
        }
        table.last_number += 1;
        let number = table.last_number;
        table.views.push(Kept {
            number,
            connection: connection.clone(),
            view,
        });
        Ok(number)
    })
}

/// Autoreleases the views of the editors closed since the last call, into the pool there is now.
///
/// A close may be made while an event of the view's is still being handled, by a run of the loop
/// inside its handler: the view is to live until that is over, so it is not released with the pool
/// of the server's turn, and this is called once that pool has drained.
pub(crate) fn release_closed() {
    for view in CLOSED.take() {
        let _ = Retained::autorelease_ptr(view);
    }
}

/// A view of the app's, taken from those kept. Dropping it lets go of the view.
pub(crate) struct KeptView(Retained<NSView>);

/// What has happened to the containers and panels of one connection, and the wake that has it
/// looked at.
pub(crate) struct Happened {
    events: RefCell<VecDeque<(WindowId, Event)>>,
    waker: Waker,
}

impl Happened {
    pub(super) fn tell(&self, id: WindowId, event: Event) {
        self.events.borrow_mut().push_back((id, event));
        self.waker.wake();
    }

    pub(super) fn is_closing(&self, id: WindowId) -> bool {
        self.events
            .borrow()
            .iter()
            .any(|(other, event)| *other == id && matches!(event, Event::Close))
    }
}

/// The editors of one connection, inside views of the app's and in panels of its own.
pub(crate) struct Views {
    connection: Progress,
    happened: Rc<Happened>,
}

impl Views {
    pub(crate) fn new(connection: Progress, waker: Waker) -> Views {
        Views {
            connection,
            happened: Rc::new(Happened {
                events: RefCell::default(),
                waker,
            }),
        }
    }

    /// Makes a panel of the app's for an editor, hidden.
    pub(crate) fn create_window(&mut self, title: &str) -> Result<Window, Error> {
        require_application()?;
        Windows::of_app(Rc::clone(&self.happened))
            .create(title)
            .map_err(|e| Error::new(ErrorKind::Unsupported, format!("open: {e}")))
    }

    /// Takes the view kept under `number` for this connection. A number is good once.
    pub(crate) fn take(&mut self, number: u64) -> Result<KeptView, Error> {
        TABLE
            .with_borrow_mut(|table| {
                let index = table.views.iter().position(|kept| {
                    kept.number == number && kept.connection.is_same(&self.connection)
                })?;
                Some(KeptView(table.views.swap_remove(index).view))
            })
            .ok_or_else(|| {
                let what = "open: no view of this connection has that number";
                Error::new(ErrorKind::InvalidInput, what)
            })
    }

    /// Puts a container into `view`, at its top left, for an editor to go into.
    pub(crate) fn create_inside(&mut self, view: KeptView) -> Result<ContainerView, Error> {
        let parent = view.0;
        // It may have left its window since it was kept.
        if parent.window().is_none() {
            let what = "open: the view is in no window";
            return Err(Error::new(ErrorKind::InvalidInput, what));
        }
        let Some(main) = MainThreadMarker::new() else {
            return Err(Error::new(
                ErrorKind::WrongThread,
                "open: not the main thread",
            ));
        };
        let id = next_id();
        let container = Container::alloc(main).set_ivars(Ivars {
            id,
            happened: Rc::clone(&self.happened),
            outside: RefCell::new(None),
        });
        let frame = top_left(&parent, 1.0, 1.0);
        // SAFETY: `NSView`'s designated initialiser.
        let container: Retained<Container> =
            unsafe { msg_send![super(container), initWithFrame: frame] };
        // The server alone sizes the unit's view.
        container.setAutoresizesSubviews(false);
        // The side that gives way is the one below, which keeps the container at the top.
        let below = if parent.isFlipped() {
            NSAutoresizingMaskOptions::ViewMaxYMargin
        } else {
            NSAutoresizingMaskOptions::ViewMinYMargin
        };
        container.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMaxXMargin | below);
        // Before the container is in it: the app's view runs code of its own as it takes a
        // subview, and may close its window there.
        container.follow_window(parent.window().as_deref());
        // Nothing of the server's is borrowed while it does.
        parent.addSubview(&container);
        container.remember_focus();
        Ok(ContainerView { container, parent })
    }

    /// The next thing that happened: a container's window closing, or something to a panel.
    pub(crate) fn poll(&mut self) -> Option<(WindowId, Event)> {
        self.happened.events.borrow_mut().pop_front()
    }
}

/// Fails while the app has not made its `NSApplication`: the server makes none, and an editor of
/// a unit in another process cannot be shown without one.
fn require_application() -> Result<(), Error> {
    if MainThreadMarker::new()
        .and_then(application_there_is)
        .is_some()
    {
        return Ok(());
    }
    let what = "open: your program has no NSApplication yet";
    Err(Error::new(ErrorKind::Unsupported, what))
}

/// The frame of that size at the top left of `view`.
fn top_left(view: &NSView, width: f64, height: f64) -> NSRect {
    let bounds = view.bounds();
    let y = if view.isFlipped() {
        bounds.origin.y
    } else {
        bounds.origin.y + bounds.size.height - height
    };
    NSRect::new(NSPoint::new(bounds.origin.x, y), NSSize::new(width, height))
}

struct Ivars {
    id: WindowId,
    happened: Rc<Happened>,
    /// What had the keyboard last while the editor did not.
    outside: RefCell<Option<Weak<NSResponder>>>,
}

define_class!(
    // SAFETY: `NSView` may be subclassed, `viewDidMoveToWindow` is for that, and there is no
    // `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TuttiPluginEditorContainer"]
    #[ivars = Ivars]
    struct Container;

    impl Container {
        /// Follows the window it is in now, if any. A move to no window closes nothing.
        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            self.follow_window(self.window().as_deref());
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _: &NSNotification) {
            let ivars = self.ivars();
            ivars.happened.tell(ivars.id, Event::Close);
        }

        #[unsafe(method(windowDidUpdate:))]
        fn window_did_update(&self, _: &NSNotification) {
            self.remember_focus();
        }
    }
);

impl Container {
    /// Hears the close of `window`, and of no other from here on.
    fn follow_window(&self, window: Option<&NSWindow>) {
        self.forget_window();
        let Some(window) = window else { return };
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: the methods take the notification, and `ContainerView`'s drop removes the
        // observer. The names are AppKit's.
        unsafe {
            center.addObserver_selector_name_object(
                self,
                sel!(windowWillClose:),
                Some(NSWindowWillCloseNotification),
                Some(window),
            );
            center.addObserver_selector_name_object(
                self,
                sel!(windowDidUpdate:),
                Some(NSWindowDidUpdateNotification),
                Some(window),
            );
        }
    }

    fn forget_window(&self) {
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: names of AppKit's; removing what was not added does nothing.
        unsafe {
            for name in [NSWindowWillCloseNotification, NSWindowDidUpdateNotification] {
                center.removeObserver_name_object(self, Some(name), None);
            }
        }
    }

    /// Whether `responder` is a view in this one.
    fn holds(&self, responder: &NSResponder) -> bool {
        responder
            .downcast_ref::<NSView>()
            .is_some_and(|view| view.isDescendantOf(self))
    }

    /// Notes what has the keyboard, when that is not the editor.
    fn remember_focus(&self) {
        let Some(responder) = self.window().and_then(|window| window.firstResponder()) else {
            return;
        };
        let responder = edited_by(responder);
        if !self.holds(&responder) {
            *self.ivars().outside.borrow_mut() = Some(Weak::from_retained(&responder));
        }
    }

    /// Gives the keyboard back, if the editor has it: to what had it before if that is still in the
    /// window, else to `parent`.
    fn give_focus_back(&self, parent: &NSView) {
        let Some(window) = self.window() else { return };
        if !window
            .firstResponder()
            .is_some_and(|responder| self.holds(&responder))
        {
            return;
        }
        let before = self.ivars().outside.borrow().as_ref().and_then(Weak::load);
        // The window itself: nothing had the keyboard.
        if before
            .as_deref()
            .is_some_and(|before| before.downcast_ref::<NSWindow>().is_some())
        {
            window.makeFirstResponder(None);
            return;
        }
        let is_there = |responder: &NSResponder| {
            responder
                .downcast_ref::<NSView>()
                .and_then(NSView::window)
                .is_some_and(|other| ptr::eq(&*other, &*window))
        };
        match before.filter(|before| is_there(before)) {
            Some(before) => window.makeFirstResponder(Some(&before)),
            None => window.makeFirstResponder(Some(parent)),
        };
    }
}

/// What the user types into: for the window's field editor, the field it edits.
fn edited_by(responder: Retained<NSResponder>) -> Retained<NSResponder> {
    let field = responder
        .downcast_ref::<NSTextView>()
        .filter(|text| text.isFieldEditor())
        .and_then(|text| {
            // SAFETY: a property of no arguments that gives an object or nil.
            let delegate: Option<Retained<AnyObject>> = unsafe { msg_send![text, delegate] };
            delegate?.downcast::<NSResponder>().ok()
        });
    field.unwrap_or(responder)
}

/// A container in a view of the app's, with the unit's view in it while the editor is open.
/// Dropping it takes it out.
pub(crate) struct ContainerView {
    container: Retained<Container>,
    /// The app's view.
    parent: Retained<NSView>,
}

impl ContainerView {
    /// Whether its window is closing, and [`Views::poll`] has yet to say so.
    pub(crate) fn is_closing(&self) -> bool {
        let ivars = self.container.ivars();
        ivars.happened.is_closing(ivars.id)
    }

    pub(crate) fn id(&self) -> WindowId {
        self.container.ivars().id
    }

    /// Gives the container `size`, at the top left of the app's view; false for a size no view has.
    pub(crate) fn resize(&self, size: EditorSize) -> bool {
        let sides = 1..=SIDE;
        if !sides.contains(&size.width) || !sides.contains(&size.height) {
            return false;
        }
        let frame = top_left(&self.parent, size.width.into(), size.height.into());
        self.container.setFrame(frame);
        let units = self.container.subviews();
        for index in 0..units.count() {
            let unit = units.objectAtIndex(index);
            if unit.frame().origin != NSPoint::ZERO {
                unit.setFrameOrigin(NSPoint::ZERO);
            }
        }
        true
    }

    /// Makes ready for the unit's view to be taken out: gives the keyboard back, and keeps that
    /// view and its controller past this turn ([`release_closed`]).
    pub(crate) fn begin_close(&self) {
        self.container.give_focus_back(&self.parent);
        keep_past_turn(&self.container);
    }
}

/// Keeps the views in `holder`, and their controllers, until [`release_closed`].
pub(super) fn keep_past_turn(holder: &NSView) {
    let units = holder.subviews();
    for index in 0..units.count() {
        let unit = units.objectAtIndex(index);
        // SAFETY: the responder after a view is its controller or superview, both alive here.
        let controller = unsafe { unit.nextResponder() }
            .filter(|next| next.downcast_ref::<NSViewController>().is_some());
        CLOSED.with_borrow_mut(|closed| {
            closed.extend(controller);
            closed.push(Retained::into_super(unit));
        });
    }
}

impl HasWindowHandle for ContainerView {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view: &NSView = &self.container;
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(NonNull::from(view).cast()));
        // SAFETY: the view is retained by `self`, which the handle borrows.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl Drop for ContainerView {
    fn drop(&mut self) {
        // With no unit's view in it, as after a close, this has nothing to keep.
        self.container.give_focus_back(&self.parent);
        self.container.forget_window();
        self.container.removeFromSuperview();
    }
}
