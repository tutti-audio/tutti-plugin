//! A window of the app's on Windows, on a thread of its own with a message loop, and what a case does to the server's
//! window inside it.

use std::ptr;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use tutti_plugin_client::raw_window_handle::{RawWindowHandle, Win32WindowHandle};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
    GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GW_CHILD, GW_HWNDNEXT, GetClientRect,
    GetMessageW, GetWindow, IsWindow, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW,
    PostThreadMessageW, TranslateMessage, WM_APP, WM_KEYDOWN, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE,
};

use crate::editor::served::{Screen, loop_until};
use crate::os::Raw;

/// The DPI awareness of an app's window.
#[derive(Clone, Copy)]
pub(crate) enum Awareness {
    Unaware,
    PerMonitor,
}

/// Whether the two windows have one DPI awareness context.
pub(crate) fn same_awareness(one: u64, other: u64) -> bool {
    // SAFETY: looks at windows' contexts, which the calls take from any process.
    unsafe {
        AreDpiAwarenessContextsEqual(
            GetWindowDpiAwarenessContext(one as usize as HWND),
            GetWindowDpiAwarenessContext(other as usize as HWND),
        ) != 0
    }
}

/// Posts `window` a press of the virtual key `key`.
pub(crate) fn post_key(window: u64, key: u8) {
    // SAFETY: a key message with no pointer.
    let posted = unsafe { PostMessageW(window as usize as HWND, WM_KEYDOWN, usize::from(key), 0) };
    assert_ne!(posted, 0, "the key was not posted");
}

/// The messages the window's thread is asked with, each with a window in `wParam`.
const DESTROY: u32 = WM_APP + 1;
const FOCUS: u32 = WM_APP + 2;
const QUIT: u32 = WM_APP + 3;

/// A window of the app's: one of the system's `STATIC` class, on a thread that runs its message loop, as the server's
/// calls need of the thread of a window it puts its own into.
pub(crate) struct AppWindow {
    window: usize,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl AppWindow {
    pub(crate) fn new(_: &Screen) -> AppWindow {
        AppWindow::of(Awareness::PerMonitor)
    }

    /// A window of this DPI awareness.
    pub(crate) fn of(awareness: Awareness) -> AppWindow {
        let context = match awareness {
            Awareness::Unaware => DPI_AWARENESS_CONTEXT_UNAWARE,
            Awareness::PerMonitor => DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        let (made, is_made) = mpsc::channel();
        let context = context as usize;
        let thread = thread::spawn(move || {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: a context of the system's; a class the system has, with a NUL-terminated name, and no parent,
            // menu or parameter. `MSG` is a plain C struct, and the look makes the thread's queue before anything is
            // posted to it.
            let (window, mut message) = unsafe {
                SetThreadDpiAwarenessContext(context as DPI_AWARENESS_CONTEXT);
                let mut message: MSG = std::mem::zeroed();
                PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_NOREMOVE);
                let window = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    ptr::null(),
                    WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE,
                    50,
                    60,
                    800,
                    600,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                );
                (window, message)
            };
            // SAFETY: the calling thread's own id.
            let _ = made.send((window as usize, unsafe { GetCurrentThreadId() }));
            // SAFETY: `message` is writable; a null window takes every message of the thread.
            while unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } > 0 {
                let asked = message.wParam as HWND;
                // SAFETY: the calls are made on the thread of the app's window, on the message `GetMessageW` wrote.
                unsafe {
                    match message.message {
                        DESTROY if message.hwnd.is_null() => {
                            DestroyWindow(asked);
                        }
                        FOCUS if message.hwnd.is_null() => {
                            SetFocus(asked);
                        }
                        QUIT if message.hwnd.is_null() => break,
                        _ => {
                            TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                }
            }
        });
        let (window, thread_id) = is_made.recv().expect("the app's thread");
        assert_ne!(window, 0, "no window");
        AppWindow {
            window,
            thread_id,
            thread: Some(thread),
        }
    }

    fn ask(&self, message: u32, window: u64) {
        // SAFETY: a thread message with a number in it.
        let posted = unsafe { PostThreadMessageW(self.thread_id, message, window as usize, 0) };
        assert_ne!(posted, 0, "the app's thread takes no message");
    }

    pub(crate) fn id(&self) -> u64 {
        self.window as u64
    }

    pub(crate) fn handle(&self) -> Raw {
        let window = std::num::NonZeroIsize::new(self.window as isize).expect("a window");
        Raw(RawWindowHandle::Win32(Win32WindowHandle::new(window)))
    }

    /// Has the window's thread give `window` the keyboard focus.
    pub(crate) fn focus(&self, window: u64) {
        self.ask(FOCUS, window);
    }

    /// Destroys the window, as an app that goes wrong, and waits until it is gone.
    pub(crate) fn destroy(&self) {
        self.ask(DESTROY, self.id());
        self.gone(self.id());
    }

    pub(crate) fn exists(&self) -> bool {
        exists(self.id())
    }

    pub(crate) fn children(&self) -> Vec<u64> {
        let mut children = Vec::new();
        // SAFETY: looks at numbers, which need name no window.
        unsafe {
            let mut child = GetWindow(self.window as HWND, GW_CHILD);
            while !child.is_null() {
                children.push(child as usize as u64);
                child = GetWindow(child, GW_HWNDNEXT);
            }
        }
        children
    }

    /// Waits until the client area of `window` is `size`.
    pub(crate) fn sized(&self, window: u64, size: (u32, u32)) {
        loop_until(&format!("window of size {size:?}"), || {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: a number, which need name no window, and a writable rect.
            let found = unsafe { GetClientRect(window as usize as HWND, &mut rect) } != 0;
            (found && (rect.right, rect.bottom) == (size.0 as i32, size.1 as i32)).then_some(())
        });
    }

    /// Waits until `window` is no window.
    pub(crate) fn gone(&self, window: u64) {
        loop_until("the window goes", || (!exists(window)).then_some(()));
    }
}

impl Drop for AppWindow {
    fn drop(&mut self) {
        // The window goes with its thread.
        self.ask(QUIT, 0);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn exists(window: u64) -> bool {
    // SAFETY: a look at a number, which need name no window.
    unsafe { IsWindow(window as usize as HWND) != 0 }
}
