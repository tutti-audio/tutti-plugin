//! The editor windows on Windows, of one class, whose procedure tells the server what happens to
//! them: top-level ones, and children of a window of the app's.
//!
//! What the VST 3 SDK's sample host does is followed (`editorhost`, `win32/window.cpp`): the size a
//! user drags to is asked of the plugin in `WM_SIZING`, a change of DPI is told as a new scale, and
//! the window gives the focus on to the plugin's window inside it. Windows moves, sizes and tracks
//! menus in loops of its own, inside the window procedure, so each window has a timer whose
//! `WM_TIMER` gives the server a turn there.
//!
//! A child of another process's window shares its input with it: the system attaches the two
//! threads' queues, and what is sent between them is waited for. So the child is made with
//! `WS_EX_NOPARENTNOTIFY`, passes no notice of the plugin's windows or of a cursor up, and takes no
//! activation. What is left goes to the app's thread: the system's own messages when a window is
//! made or destroyed inside it and when the focus moves, and a click's `WM_MOUSEACTIVATE` or a
//! wheel nothing took, which `DefWindowProc` passes to the parent.
//!
//! A window shares its parent's DPI awareness context, since a parent hosts no child of a higher
//! one, also with mixed hosting (`SetThreadDpiHostingBehavior`, which is for the thread that made
//! the parent, and lets it host lower ones only). The plugin is called with the thread in that
//! context ([`Window::within`]), so its windows are made in it, and sizes are in the units of the
//! app's window.

use std::cell::Cell;
use std::io;
use std::num::NonZeroIsize;
use std::ptr;
use std::rc::Rc;
use std::sync::OnceLock;

use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use tutti_plugin_host::EditorSize;
use tutti_plugin_host::keyboard_types::{Key, NamedKey};
use tutti_plugin_wire::Parent;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT, GetDpiForWindow, GetWindowDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, MAPVK_VK_TO_CHAR, MapVirtualKeyW, SetFocus,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GW_CHILD, GWL_STYLE,
    GWLP_USERDATA, GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowRect, HTCLIENT, IDC_ARROW,
    IsChild, IsWindow, LoadCursorW, RegisterClassExW, SIZE_MINIMIZED, SW_SHOWNA, SW_SHOWNORMAL,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, WA_INACTIVE,
    WM_ACTIVATE, WM_CLOSE, WM_DPICHANGED, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_NCDESTROY,
    WM_PARENTNOTIFY, WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_SIZING, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_TIMER, WMSZ_BOTTOMLEFT, WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WNDCLASSEXW,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_APPWINDOW, WS_EX_NOPARENTNOTIFY,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SIZEBOX, WS_SYSMENU, WS_VISIBLE,
};

use crate::os::windows::Descriptor;
use crate::os::{Event, WindowId, key_event, served};

/// The timer of a window, which gives the server a turn while Windows runs a loop of its own.
const TURN: usize = 1;
/// How often, in milliseconds: Windows' shortest.
const TURN_EVERY: u32 = 10;

const STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
const RESIZING: u32 = WS_SIZEBOX | WS_MAXIMIZEBOX;

/// The largest side given to a window.
const SIDE: u32 = 32767;

struct State {
    /// Null once the system has destroyed it, with the app's window it was inside.
    window: Cell<HWND>,
    /// The window's number, which outlives it.
    id: WindowId,
    /// The app's window's context, for a window inside it; `None` for a top-level one.
    inside: Option<DPI_AWARENESS_CONTEXT>,
    /// The size of the client area the server last gave or was last told.
    size: Cell<(u32, u32)>,
    /// The server is changing the window, whose sizes on the way are nobody's news.
    own: Cell<bool>,
    resizable: Cell<bool>,
}

pub(crate) struct Windows;

pub(crate) struct Window(Rc<State>);

impl Windows {
    pub(crate) fn of_server_program() -> Windows {
        Windows
    }

    pub(crate) fn create(&mut self, title: &str) -> io::Result<Window> {
        let failed = || {
            let why = io::Error::last_os_error();
            io::Error::other(format!("no display: no window was made: {why}"))
        };
        let class = class().ok_or_else(failed)?;
        let title = wide(title);
        // SAFETY: the class is registered, the strings are NUL-terminated and live for the call, and there is no
        // parent, menu or parameter.
        let window = served::without(|| unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                STYLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        });
        if window.is_null() {
            return Err(failed());
        }
        Ok(Window::new(window, None))
    }

    pub(crate) fn create_inside(&mut self, parent: Parent) -> io::Result<Window> {
        let none = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_owned());
        let Parent::Win32(parent) = parent else {
            return Err(none(
                "not a Win32 window, and the server's windows are Win32's",
            ));
        };
        let parent = parent as usize as HWND;
        // SAFETY: a look at the number, which need name no window.
        if unsafe { IsWindow(parent) } == 0 {
            return Err(none("no window has the id"));
        }
        let failed = || {
            let why = io::Error::last_os_error();
            io::Error::other(format!("no window was made inside the app's: {why}"))
        };
        let class = class().ok_or_else(failed)?;
        // SAFETY: as above: a window that went meanwhile gives no context, and no window is made in it.
        let context = unsafe { GetWindowDpiAwarenessContext(parent) };
        let window = in_context(context, || {
            // SAFETY: the class is registered and its name lives for the call. `parent` is a window of another
            // process or of this one, which the system checks.
            served::without(|| unsafe {
                CreateWindowExW(
                    WS_EX_NOPARENTNOTIFY,
                    class.as_ptr(),
                    ptr::null(),
                    WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                    0,
                    0,
                    1,
                    1,
                    parent,
                    ptr::null_mut(),
                    GetModuleHandleW(ptr::null()),
                    ptr::null(),
                )
            })
        });
        if window.is_null() {
            return Err(failed());
        }
        Ok(Window::new(window, Some(context)))
    }

    pub(crate) fn poll(&mut self) -> Option<(WindowId, Event)> {
        served::queued()
    }

    /// A window procedure passes a key on itself.
    pub(crate) fn unhandled(&mut self, _: WindowId) {}

    /// Nothing: the windows' events come to the thread itself.
    pub(crate) fn watch<K>(&self, _: K, _: &mut Vec<(K, Descriptor)>) {}
}

/// Runs `call` with the thread's DPI awareness context `context`, when the system takes it.
fn in_context<R>(context: DPI_AWARENESS_CONTEXT, call: impl FnOnce() -> R) -> R {
    /// Puts the thread's own back, also past a panic.
    struct Restore(DPI_AWARENESS_CONTEXT);

    impl Drop for Restore {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the context the thread had.
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    // SAFETY: a context the system gave; one it does not take changes nothing and gives null.
    let _restore = Restore(unsafe { SetThreadDpiAwarenessContext(context) });
    call()
}

/// The class of the windows, registered once; `None` when it is refused.
fn class() -> Option<&'static [u16]> {
    static CLASS: OnceLock<Option<Vec<u16>>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let name = wide("tutti-plugin-server editor");
            // SAFETY: zeroes are a value of this C struct.
            let mut class: WNDCLASSEXW = unsafe { std::mem::zeroed() };
            class.cbSize = size_of::<WNDCLASSEXW>() as u32;
            class.lpfnWndProc = Some(procedure);
            // SAFETY: the running module, and a cursor the system has.
            unsafe {
                class.hInstance = GetModuleHandleW(ptr::null());
                class.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
            }
            class.lpszClassName = name.as_ptr();
            // SAFETY: `class` is filled and its name lives for the call.
            (unsafe { RegisterClassExW(&class) } != 0).then_some(name)
        })
        .as_deref()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .take_while(|&unit| unit != 0)
        .chain([0])
        .collect()
}

/// The frame's part of a window's size: how much wider and taller it is than its client area.
fn frame(window: HWND) -> (i32, i32) {
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut client = outer;
    // SAFETY: a window of this thread, and two writable rects.
    unsafe {
        GetWindowRect(window, &mut outer);
        GetClientRect(window, &mut client);
    }
    (
        outer.right - outer.left - client.right,
        outer.bottom - outer.top - client.bottom,
    )
}

/// `WM_SIZING`: puts in `rect`, the window the user drags to by `edge`, the size the plugin would
/// have.
fn constrain(state: &State, edge: u32, rect: &mut RECT) {
    let (wide, high) = frame(state.window.get());
    let asked = EditorSize::new(
        u32::try_from(rect.right - rect.left - wide).unwrap_or(0),
        u32::try_from(rect.bottom - rect.top - high).unwrap_or(0),
    );
    let Some(size) = served::sizing(state.id, asked) else {
        return;
    };
    if size == asked || size.width > SIDE || size.height > SIDE {
        return;
    }
    let (width, height) = (size.width as i32 + wide, size.height as i32 + high);
    // The edges not dragged stay.
    if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
        rect.left = rect.right - width;
    } else {
        rect.right = rect.left + width;
    }
    if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
        rect.top = rect.bottom - height;
    } else {
        rect.bottom = rect.top + height;
    }
}

/// The name of the virtual key `key`, and whether it is on the number pad. `extended` is the key's
/// flag of that name.
fn name(key: u32, shift: bool, extended: bool) -> Option<(Key, bool)> {
    use NamedKey as N;
    let named = |key| Some((Key::Named(key), false));
    match key {
        0x08 => named(N::Backspace),
        0x09 => named(N::Tab),
        0x0c => named(N::Clear),
        0x0d => Some((Key::Named(N::Enter), extended)),
        0x10 => named(N::Shift),
        0x11 => named(N::Control),
        0x12 => named(N::Alt),
        0x1b => named(N::Escape),
        0x21 => named(N::PageUp),
        0x22 => named(N::PageDown),
        0x23 => named(N::End),
        0x24 => named(N::Home),
        0x25 => named(N::ArrowLeft),
        0x26 => named(N::ArrowUp),
        0x27 => named(N::ArrowRight),
        0x28 => named(N::ArrowDown),
        0x2d => named(N::Insert),
        0x2e => named(N::Delete),
        0x60..=0x69 => {
            char::from_digit(key - 0x60, 10).map(|c| (Key::Character(c.to_string()), true))
        }
        0x70 => named(N::F1),
        0x71 => named(N::F2),
        0x72 => named(N::F3),
        0x73 => named(N::F4),
        0x74 => named(N::F5),
        0x75 => named(N::F6),
        0x76 => named(N::F7),
        0x77 => named(N::F8),
        0x78 => named(N::F9),
        0x79 => named(N::F10),
        0x7a => named(N::F11),
        0x7b => named(N::F12),
        _ => {
            // SAFETY: a table look-up of the keyboard layout's.
            let code = unsafe { MapVirtualKeyW(key, MAPVK_VK_TO_CHAR) } & 0xffff;
            let typed = char::from_u32(code).filter(|c| !c.is_control())?;
            let typed = if shift {
                typed.to_uppercase().to_string()
            } else {
                typed.to_lowercase().to_string()
            };
            Some((Key::Character(typed), false))
        }
    }
}

/// A key message of the window's own; true when the plugin took it.
fn key(state: &State, message: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    // SAFETY: a look at this thread's keyboard state.
    let is_down = |key: i32| unsafe { GetKeyState(key) } < 0;
    let modifiers = [
        is_down(0x10),
        is_down(0x11),
        is_down(0x12),
        is_down(0x5b) || is_down(0x5c),
    ];
    let extended = lparam & (1 << 24) != 0;
    let Some((key, numpad)) = name(wparam as u32, modifiers[0], extended) else {
        return false;
    };
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    let event = Event::Key(key_event(key, down, modifiers, numpad));
    served::deliver(state.id, event)
}

/// The system destroyed a window inside the app's.
fn destroyed(window: HWND, state: &State) {
    state.window.set(ptr::null_mut());
    // SAFETY: the window's own user data, which is not looked at again.
    unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, 0) };
    served::deliver(state.id, Event::Close);
}

/// Answers `WM_SETCURSOR` for a window inside the app's.
fn set_cursor(window: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if wparam as HWND == window && (lparam as u32 & 0xffff) == HTCLIENT {
        // SAFETY: a cursor the system has.
        unsafe { SetCursor(LoadCursorW(ptr::null_mut(), IDC_ARROW)) };
        return 1;
    }
    0
}

/// A `WM_SIZE` the server did not cause.
fn resized(state: &State, lparam: LPARAM) {
    let size = (lparam as u32 & 0xffff, (lparam as u32 >> 16) & 0xffff);
    if state.size.replace(size) != size {
        served::deliver(state.id, Event::Resized(EditorSize::new(size.0, size.1)));
    }
}

/// Answers `WM_DPICHANGED`.
///
/// # Safety
///
/// `wparam` and `lparam` are those of a `WM_DPICHANGED` the system sent `window`, during that
/// message.
unsafe fn scale_changed(window: HWND, id: WindowId, wparam: WPARAM, lparam: LPARAM) {
    // SAFETY: the message's `lParam` is the rect Windows suggests.
    if let Some(rect) = unsafe { (lparam as *const RECT).as_ref() } {
        // The place alone: the size is the plugin's, which the scale may change.
        // SAFETY: a window of this thread.
        served::without(|| unsafe {
            SetWindowPos(
                window,
                ptr::null_mut(),
                rect.left,
                rect.top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        });
    }
    let scale = f64::from((wparam & 0xffff) as u32) / 96.0;
    served::deliver(id, Event::Scale(scale));
}

/// The window has the focus: it goes on to the plugin's window in it.
fn focus_given(window: HWND, state: &State) {
    if state.inside.is_some() {
        served::deliver(state.id, Event::Focus(true));
    }
    // SAFETY: a window of this thread and its child, when it has one.
    unsafe {
        let child = GetWindow(window, GW_CHILD);
        if !child.is_null() {
            SetFocus(child);
        }
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the window's own user data: null, or the `State` its `Window` keeps.
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
    if state.is_null() {
        // SAFETY: the arguments the system gave.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    }
    // What the server does when told may drop the `Window`, so the call keeps the state for itself.
    // SAFETY: the pointer is from `Rc::as_ptr` of an `Rc` that is alive, on this thread.
    let state = unsafe {
        Rc::increment_strong_count(state);
        Rc::from_raw(state)
    };
    let id = state.id;
    let inside = state.inside.is_some();
    match message {
        // Destroyed by the system, with the app's window: ours to destroy no longer.
        WM_NCDESTROY if inside => destroyed(window, &state),
        // Not up to the app's window: the parent is another thread's.
        WM_PARENTNOTIFY if inside => return 0,
        // Nor the cursor: over this window it is the arrow, and over the plugin's windows their own.
        WM_SETCURSOR if inside => return set_cursor(window, wparam, lparam),
        // A child window is told of no activation, so its focus is the editor's.
        WM_KILLFOCUS if inside => {
            // SAFETY: a window of this thread and the window the focus goes to, which may be none.
            let within = unsafe { IsChild(window, wparam as HWND) } != 0;
            if !within {
                served::deliver(id, Event::Focus(false));
            }
        }
        WM_CLOSE => {
            served::deliver(id, Event::Close);
            return 0;
        }
        WM_TIMER if wparam == TURN => {
            served::turn();
            return 0;
        }
        WM_SIZING => {
            // SAFETY: the message's `lParam` is the rect being dragged, writable.
            if let Some(rect) = unsafe { (lparam as *mut RECT).as_mut() } {
                constrain(&state, wparam as u32, rect);
                return 1;
            }
        }
        WM_SIZE if wparam != SIZE_MINIMIZED as usize && !state.own.get() => {
            resized(&state, lparam);
            return 0;
        }
        WM_DPICHANGED => {
            // SAFETY: this message's own arguments.
            unsafe { scale_changed(window, id, wparam, lparam) };
            return 0;
        }
        WM_ACTIVATE => {
            let focused = (wparam & 0xffff) as u32 != WA_INACTIVE;
            served::deliver(id, Event::Focus(focused));
        }
        WM_SETFOCUS => {
            focus_given(window, &state);
            return 0;
        }
        // One the plugin took goes no further.
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
            if key(&state, message, wparam, lparam) =>
        {
            return 0;
        }
        _ => {}
    }
    // SAFETY: the arguments the system gave.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

impl Window {
    /// The `Window` of a window just made, which its procedure finds from here on.
    fn new(window: HWND, inside: Option<DPI_AWARENESS_CONTEXT>) -> Window {
        let state = Rc::new(State {
            window: Cell::new(window),
            id: window as usize as WindowId,
            inside,
            size: Cell::new((0, 0)),
            own: Cell::new(false),
            resizable: Cell::new(false),
        });
        // SAFETY: a window of this thread. The pointer is to the `State` the `Window` keeps, and is taken back before
        // the window is destroyed. The timer is the window's and ends with it.
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, Rc::as_ptr(&state) as isize);
            SetTimer(window, TURN, TURN_EVERY, None);
        }
        Window(state)
    }

    pub(crate) fn id(&self) -> WindowId {
        self.0.id
    }

    /// Whether the window is inside one of the app's.
    pub(crate) fn inside(&self) -> bool {
        self.0.inside.is_some()
    }

    /// Runs `call` in the app's window's DPI awareness context, for a window inside it.
    pub(crate) fn within<R>(&self, call: impl FnOnce() -> R) -> R {
        match self.0.inside {
            Some(context) => in_context(context, call),
            None => call(),
        }
    }

    pub(crate) fn scale(&self) -> f64 {
        // SAFETY: a window of this thread, or null, which has none.
        let dpi = unsafe { GetDpiForWindow(self.0.window.get()) };
        if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
    }

    /// Gives the client area `size`; false for a size no window has.
    pub(crate) fn resize(&self, size: EditorSize) -> bool {
        let sides = 1..=SIDE;
        let window = self.0.window.get();
        if !sides.contains(&size.width) || !sides.contains(&size.height) || window.is_null() {
            return false;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: size.width as i32,
            bottom: size.height as i32,
        };
        self.0.size.set((size.width, size.height));
        self.0.own.set(true);
        // SAFETY: a window of this thread and a writable rect.
        let done = served::without(|| unsafe {
            // A child has no frame, so its window is its client area.
            if !self.inside() {
                let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
                AdjustWindowRectExForDpi(
                    &mut rect,
                    style,
                    0,
                    WS_EX_APPWINDOW,
                    GetDpiForWindow(window),
                );
            }
            SetWindowPos(
                window,
                ptr::null_mut(),
                0,
                0,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            ) != 0
        });
        self.0.own.set(false);
        done
    }

    /// Asks for `size` in answer to a size the window was given.
    pub(crate) fn correct_size(&self, _outside: EditorSize, size: EditorSize) {
        self.resize(size);
    }

    pub(crate) fn resizable(&self) -> bool {
        self.0.resizable.get()
    }

    /// A window inside the app's has no frame to be resized by.
    pub(crate) fn set_resizable(&self, resizable: bool) {
        if self.inside() {
            return;
        }
        self.0.resizable.set(resizable);
        let window = self.0.window.get();
        self.0.own.set(true);
        // SAFETY: a window of this thread.
        served::without(|| unsafe {
            let visible = GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_VISIBLE;
            let style = STYLE | visible | if resizable { RESIZING } else { 0 };
            SetWindowLongPtrW(window, GWL_STYLE, style as isize);
            SetWindowPos(
                window,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        });
        self.0.own.set(false);
        // Another frame around the same window leaves another client area.
        let (width, height) = self.0.size.get();
        self.resize(EditorSize::new(width, height));
    }

    /// Shows the window and asks for it to be in front. Windows lets a process that is not in front
    /// do that only when the one that is allows it; otherwise the window is shown and its taskbar
    /// button flashes.
    ///
    /// One inside the app's window is shown without being activated.
    pub(crate) fn show(&self) {
        let window = self.0.window.get();
        if window.is_null() {
            return;
        }
        let inside = self.inside();
        // SAFETY: a window of this thread.
        served::without(|| unsafe {
            if inside {
                ShowWindow(window, SW_SHOWNA);
            } else {
                ShowWindow(window, SW_SHOWNORMAL);
                SetForegroundWindow(window);
            }
        });
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let window =
            NonZeroIsize::new(self.0.window.get() as isize).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(window));
        // SAFETY: the window exists for as long as `self` does, which the handle borrows.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let window = self.0.window.get();
        // Gone already: its number may name another window by now.
        if window.is_null() {
            return;
        }
        // SAFETY: the window this made, on its thread. Its procedure no longer finds the state.
        served::without(|| unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            DestroyWindow(window);
        });
    }
}

#[cfg(test)]
mod tests;
