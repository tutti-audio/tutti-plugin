use std::time::Duration;

use tutti_plugin_host::EditorSize;
use tutti_plugin_host::web_time::Instant;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, PostMessageW, SendMessageW, WM_CLOSE, WM_SIZING, WMSZ_BOTTOMRIGHT,
};

use super::{Window, Windows, frame};
use crate::os::{Event, MainLoop, Served, WindowId};

/// What a server is told by the waits.
#[derive(Default)]
struct Told {
    turns: usize,
    closed: Vec<WindowId>,
}

impl Served for Told {
    fn turn(&mut self) {
        self.turns += 1;
    }

    fn event(&mut self, window: WindowId, event: Event) -> bool {
        if matches!(event, Event::Close) {
            self.closed.push(window);
        }
        false
    }

    /// A plugin whose sizes go in steps of ten.
    fn sizing(&mut self, _: WindowId, size: EditorSize) -> EditorSize {
        EditorSize::new(size.width / 10 * 10, size.height / 10 * 10)
    }
}

/// Waits until `done`, for at most long enough to tell a hang.
fn wait_until(main_loop: &mut MainLoop, told: &mut Told, done: impl Fn(&Told) -> bool) {
    let limit = Instant::now() + Duration::from_secs(60);
    while !done(told) {
        assert!(Instant::now() < limit, "the waits never told it");
        let _ = main_loop.wait::<()>(Some(Instant::now() + Duration::from_millis(5)), &[], told);
    }
}

fn hwnd(window: &Window) -> HWND {
    window.id() as usize as HWND
}

fn client(window: &Window) -> (i32, i32) {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: a live window of this thread and a writable rect.
    unsafe { GetClientRect(hwnd(window), &mut rect) };
    (rect.right, rect.bottom)
}

#[test]
fn a_window_takes_the_size_it_is_given() {
    let (_main_loop, _waker) = MainLoop::new().expect("a main loop");
    let window = Windows::of_server_program()
        .create("size")
        .expect("a window");
    assert!(window.resize(EditorSize::new(400, 300)));
    assert_eq!(client(&window), (400, 300));
    window.set_resizable(true);
    assert_eq!(client(&window), (400, 300));
    assert!(!window.resize(EditorSize::new(0, 300)));
}

/// A close asked for is told, and the window stays; its timer gives the server turns.
#[test]
fn a_close_is_told_and_a_window_gives_turns() {
    let (mut main_loop, _waker) = MainLoop::new().expect("a main loop");
    let window = Windows::of_server_program()
        .create("close")
        .expect("a window");
    let mut told = Told::default();
    // SAFETY: a live window of this thread; no pointers are passed.
    unsafe { PostMessageW(hwnd(&window), WM_CLOSE, 0, 0) };
    wait_until(&mut main_loop, &mut told, |told| {
        !told.closed.is_empty() && told.turns > 0
    });
    assert_eq!(told.closed, [window.id()]);
    assert!(window.resize(EditorSize::new(200, 100)));
}

/// `WM_SIZING` asks the server, from inside a wait, what size the dragged window is to have.
#[test]
fn a_dragged_size_is_constrained() {
    let (mut main_loop, _waker) = MainLoop::new().expect("a main loop");
    let window = Windows::of_server_program()
        .create("drag")
        .expect("a window");
    window.set_resizable(true);
    let (wide, high) = frame(hwnd(&window));
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 437 + wide,
        bottom: 319 + high,
    };
    let mut told = Told::default();
    crate::os::served::during(&mut told, || {
        // SAFETY: a live window of this thread, and a rect that lives for the call.
        unsafe {
            SendMessageW(
                hwnd(&window),
                WM_SIZING,
                WMSZ_BOTTOMRIGHT as usize,
                &raw mut rect as isize,
            )
        };
    });
    assert_eq!((rect.right - wide, rect.bottom - high), (430, 310));
    let _ = main_loop.wait::<()>(Some(Instant::now()), &[], &mut told);
}
