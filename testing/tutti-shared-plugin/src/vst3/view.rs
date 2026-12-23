//! The fake editor's `IPlugView`: it makes no window, records each call in the controller's transcript and asks
//! through its frame what a trigger names.

use std::ffi::CStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};

use tutti_vst3_sys::Steinberg::{
    FIDString, IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewContentScaleSupport,
    IPlugViewContentScaleSupportTrait, IPlugViewTrait, TBool, ViewRect, char16, int16,
    kNotInitialized, kPlatformTypeHWND, kPlatformTypeNSView, kPlatformTypeX11EmbedWindowID,
    kResultFalse, kResultOk, tresult,
};
use tutti_vst3_sys::{Class, ComRef, ComWrapper};

use crate::core::editor::{self, system};
use crate::core::{Core, trigger};
use crate::transcript::Kind;

/// What the controller and its view share: the view, and the frame the host gave it.
#[derive(Default)]
pub(super) struct Window {
    view: AtomicPtr<IPlugView>,
    frame: AtomicPtr<IPlugFrame>,
}

struct View {
    core: Arc<Core>,
    window: Arc<Window>,
}

impl Class for View {
    type Interfaces = (IPlugView, IPlugViewContentScaleSupport);
}

impl Window {
    /// The frame the host gave the view, or null.
    pub(super) fn frame(&self) -> *mut IPlugFrame {
        self.frame.load(Ordering::Acquire)
    }
}

/// A new view of the controller whose core is `core`, the caller's reference.
pub(super) fn create(core: &Arc<Core>, window: &Arc<Window>) -> *mut IPlugView {
    core.note(Kind::EditorCreate, 0, 0.0);
    core.set_editor_size(editor::SIZE);
    let view = ComWrapper::new(View {
        core: Arc::clone(core),
        window: Arc::clone(window),
    })
    .to_com_ptr::<IPlugView>()
    .map_or(std::ptr::null_mut(), |view| view.into_raw());
    window.view.store(view, Ordering::Release);
    view
}

impl Drop for View {
    fn drop(&mut self) {
        self.window
            .view
            .store(std::ptr::null_mut(), Ordering::Release);
        self.core.note(Kind::EditorDestroy, 0, 0.0);
        self.core.leave_window();
    }
}

fn rect((width, height): (u32, u32)) -> ViewRect {
    ViewRect {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    }
}

fn size(rect: &ViewRect) -> (u32, u32) {
    (
        (rect.right - rect.left) as u32,
        (rect.bottom - rect.top) as u32,
    )
}

/// The window system a platform type names, 0 for one the test plugin does not know.
///
/// # Safety
///
/// `platform` is null or a NUL-terminated string.
unsafe fn system_of(platform: FIDString) -> u32 {
    if platform.is_null() {
        return 0;
    }
    // SAFETY: not null, and NUL-terminated per the caller.
    let platform = unsafe { CStr::from_ptr(platform) };
    [
        (kPlatformTypeHWND, system::WIN32),
        (kPlatformTypeNSView, system::COCOA),
        (kPlatformTypeX11EmbedWindowID, system::X11),
    ]
    .into_iter()
    // SAFETY: the generated constants are NUL-terminated static strings.
    .find(|&(name, _)| unsafe { CStr::from_ptr(name) } == platform)
    .map_or(0, |(_, code)| code)
}

fn yes(ok: bool) -> tresult {
    if ok { kResultOk } else { kResultFalse }
}

/// The key the view takes for itself; every other is left to the host.
const TAKEN: char16 = b'h' as char16;

impl View {
    fn key(&self, key: char16, down: bool) -> tresult {
        self.core
            .note(Kind::EditorKey, key.into(), f64::from(u8::from(down)));
        yes(key == TAKEN)
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, platform: FIDString) -> tresult {
        // SAFETY: the host passes a NUL-terminated string.
        let code = unsafe { system_of(platform) };
        yes(code == system::NATIVE && self.core.trigger() != trigger::EDITOR_OTHER_SYSTEM)
    }

    unsafe fn attached(&self, parent: *mut std::ffi::c_void, platform: FIDString) -> tresult {
        // SAFETY: the host passes a NUL-terminated string.
        let code = unsafe { system_of(platform) };
        let handle = parent as u64;
        self.core.note(Kind::EditorParent, code, handle as f64);
        if self.core.trigger() == trigger::EDITOR_REFUSE_PARENT {
            return kResultFalse;
        }
        self.core.take_window(handle);
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        self.core.note(Kind::EditorRemoved, 0, 0.0);
        self.core.leave_window();
        kResultOk
    }

    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyDown(&self, key: char16, _code: int16, _modifiers: int16) -> tresult {
        self.key(key, true)
    }

    unsafe fn onKeyUp(&self, key: char16, _code: int16, _modifiers: int16) -> tresult {
        self.key(key, false)
    }

    unsafe fn getSize(&self, out: *mut ViewRect) -> tresult {
        // SAFETY: the host passes a writable rect or null.
        let Some(out) = (unsafe { out.as_mut() }) else {
            return kResultFalse;
        };
        self.core.note(Kind::EditorSize, 0, 0.0);
        *out = rect(self.core.editor_size());
        match self.core.trigger() {
            trigger::EDITOR_OVERFLOW => (out.left, out.right) = (-1, i32::MAX),
            trigger::EDITOR_NEGATIVE => (out.left, out.right) = (10, 0),
            _ => {}
        }
        kResultOk
    }

    unsafe fn onSize(&self, new: *mut ViewRect) -> tresult {
        // SAFETY: the host passes a rect or null.
        let Some(new) = (unsafe { new.as_ref() }) else {
            return kResultFalse;
        };
        let (width, height) = size(new);
        self.core
            .note(Kind::EditorSetSize, width, f64::from(height));
        self.core.set_editor_size((width, height));
        kResultOk
    }

    unsafe fn onFocus(&self, state: TBool) -> tresult {
        self.core
            .note(Kind::EditorFocus, u32::from(state != 0), 0.0);
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        self.core
            .note(Kind::EditorFrame, 0, f64::from(u8::from(!frame.is_null())));
        self.window.frame.store(frame, Ordering::Release);
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        self.core.note(Kind::EditorCanResize, 0, 0.0);
        kResultOk
    }

    unsafe fn checkSizeConstraint(&self, constrained: *mut ViewRect) -> tresult {
        // SAFETY: the host passes a writable rect or null.
        let Some(constrained) = (unsafe { constrained.as_mut() }) else {
            return kResultFalse;
        };
        let (width, height) = size(constrained);
        self.core.note(Kind::EditorAdjust, width, f64::from(height));
        *constrained = rect(editor::adjusted(width, height));
        kResultOk
    }
}

impl IPlugViewContentScaleSupportTrait for View {
    unsafe fn setContentScaleFactor(&self, factor: f32) -> tresult {
        self.core.note(Kind::EditorScale, 0, f64::from(factor));
        self.core.scaled(f64::from(factor));
        match self.core.trigger() {
            trigger::EDITOR_REFUSE_SCALE => kResultFalse,
            trigger::EDITOR_SCALE_LATE if !self.core.has_window() => kNotInitialized,
            _ => kResultOk,
        }
    }
}

/// Asks the host for [`editor::ASKED`] when the trigger `told` says so, recording the answer. Without a view or a frame
/// nothing is asked.
pub(super) fn ask(core: &Core, window: &Window, told: u8) {
    let view = window.view.load(Ordering::Acquire);
    let frame = window.frame.load(Ordering::Acquire);
    if view.is_null() || frame.is_null() {
        return;
    }
    let (view, frame) = (view as usize, frame as usize);
    let request = move || {
        let mut asked = rect(editor::ASKED);
        // SAFETY: the frame and the view are live: the host holds the view until the plugin is told to let go of the
        // frame, and both calls are made while the controller's own call runs.
        unsafe {
            ComRef::from_raw(frame as *mut IPlugFrame).map_or(kResultFalse, |frame| {
                frame.resizeView(view as *mut IPlugView, &mut asked)
            })
        }
    };
    let answer = match told {
        trigger::EDITOR_RESIZE => request(),
        trigger::EDITOR_RESIZE_THREAD => std::thread::spawn(request).join().unwrap_or(kResultFalse),
        _ => return,
    };
    core.note(
        Kind::EditorAnswer,
        0,
        f64::from(u8::from(answer == kResultOk)),
    );
}
