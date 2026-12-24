//! The editor: a view controller whose view records what the host does with it.

use std::cell::Cell;
use std::sync::Arc;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView, NSViewController};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::render::Shared;
use crate::core::editor::system;
use crate::core::{modal, trigger};
use crate::transcript::Kind;

/// The completion handler of a request for the view controller.
pub(super) type Completion = DynBlock<dyn Fn(*mut NSViewController)>;

pub(super) struct Ivars {
    shared: Arc<Shared>,
    /// Whether the view is changing its own size, which the host did not ask.
    resizing_itself: Cell<bool>,
    /// Whether the end of the view is recorded.
    ended: Cell<bool>,
}

impl Ivars {
    /// Records the view's end, once: as it leaves its parent, which is all a host does to end it, or, for one that was
    /// never put in a parent, as it goes. AppKit may keep a view it was done with for a while.
    fn end(&self) {
        if !self.ended.replace(true) {
            self.shared.core.note(Kind::EditorDestroy, 0, 0.0);
            self.shared.core.leave_window();
        }
    }
}

impl Drop for Ivars {
    fn drop(&mut self) {
        self.end();
    }
}

define_class!(
    // SAFETY: `NSView` is made to be subclassed, and `SharedView` has no `Drop` of its own.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TuttiSharedView"]
    #[ivars = Ivars]
    pub(super) struct SharedView;

    impl SharedView {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: the superclass's own method.
            unsafe { msg_send![super(self), setFrameSize: size] }
            if !self.ivars().resizing_itself.get() {
                self.ivars().shared.core.note(
                    Kind::EditorSetSize,
                    size.width as u32,
                    size.height,
                );
            }
        }

        #[unsafe(method(viewDidMoveToSuperview))]
        fn moved(&self) {
            let core = &self.ivars().shared.core;
            // SAFETY: a property read on the main thread.
            match unsafe { self.superview() } {
                Some(parent) => {
                    let handle = Retained::as_ptr(&parent) as u64;
                    core.note(Kind::EditorParent, system::COCOA, handle as f64);
                    core.take_window(handle);
                    if core.trigger() == trigger::EDITOR_MODAL {
                        let shared = Arc::clone(&self.ivars().shared);
                        modal::start(move || super::unit::all_values_changed_later(&shared));
                    }
                }
                None => self.ivars().end(),
            }
        }
    }
);

/// A view controller with a view of the plugin's editor size, which follows the size of its window.
pub(super) fn controller(
    shared: &Arc<Shared>,
    main: MainThreadMarker,
) -> Retained<NSViewController> {
    let (width, height) = shared.core.editor_size();
    let size = NSSize::new(f64::from(width), f64::from(height));
    shared.core.note(Kind::EditorCreate, system::COCOA, 0.0);
    let view = SharedView::alloc(main).set_ivars(Ivars {
        shared: Arc::clone(shared),
        resizing_itself: Cell::new(false),
        ended: Cell::new(false),
    });
    // SAFETY: the designated initialiser of the superclass.
    let view: Retained<SharedView> =
        unsafe { msg_send![super(view), initWithFrame: NSRect::new(NSPoint::ZERO, size)] };
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let controller = NSViewController::new(main);
    controller.setView(&view);
    state_size(&controller, size);
    controller
}

/// Says that the view is `size`, or wants to be. AppKit takes a preferred size on the main thread alone, so on another,
/// which stands for it in a test, the view takes the size itself, as the host reads it when none is preferred.
pub(super) fn state_size(controller: &NSViewController, size: NSSize) {
    if MainThreadMarker::new().is_some() {
        controller.setPreferredContentSize(size);
        return;
    }
    match controller.view().downcast::<SharedView>() {
        Ok(view) => {
            view.ivars().resizing_itself.set(true);
            view.setFrameSize(size);
            view.ivars().resizing_itself.set(false);
        }
        Err(view) => view.setFrameSize(size),
    }
}
