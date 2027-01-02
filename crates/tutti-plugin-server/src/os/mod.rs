//! What differs between the operating systems, and so all of the crate's `unsafe`: the main thread's wait and its wake,
//! the descriptors of a plugin's run loop, the editor windows, real-time priority and
//! audio workgroups.
//!
//! Each system's file has the same items:
//!
//! - `MainLoop::new` gives the wait of the thread that calls it, which is the plugins' main thread, and its [`Waker`].
//!   `MainLoop::wait` returns when its `until` has passed, a [`Waker`] was used since the last return, a descriptor it
//!   was given is ready or the OS brought the thread something to do, and it does that before it returns. It may return
//!   early. While the OS keeps the thread in a loop of its own (Windows' modal move, size and menu loops, macOS's event
//!   tracking), the wait has [`Served`] do the server's work.
//! - `Windows` makes the editor windows: `Windows::create` gives a hidden `Window` of the server's own, and
//!   `Windows::create_inside` one inside a window of the app's (an error on macOS, which has none, and of kind
//!   `InvalidInput` for an id that names no window). The first one connects to the display, an error without one. `Windows::poll` gives what happened to the windows and was not told to [`Served`]
//!   during a wait. `Windows::unhandled` passes on the last key `poll` gave that the plugin did not take.
//!   `Windows::watch` adds what a wait watches for the windows' sake.
//! - `Window`, dropped to destroy it: its raw handle, `id`, `inside`, `scale`, `resize`, `set_resizable`, `resizable`,
//!   `show` and `within`, which calls the plugin as the window needs the thread. What `resize` and `set_resizable` do to
//!   the window is told to nobody. A window inside the app's that the OS destroys with the app's says `Event::Close`, and
//!   from then on does nothing.
//! - On macOS the server in the app's process has `views` instead: editors inside views of the app's, whose
//!   `Views` and `ContainerView` stand for `Windows` and `Window`.
//! - On macOS a `Window` floats above the normal windows while the app is in front and is ordered out while it is not
//!   (`floating`); nothing of the server's interface says so.
//! - `pool` runs one pass of a thread's loop, with what the OS wants around it (macOS: an autorelease pool).
//! - `Waker::wake`, from any thread: it allocates, locks and waits for nothing, and a wake before the wait is not lost.
//! - `Descriptor`, one file descriptor of a plugin's run loop with its events; `watch` lists a run loop's, and `tell`
//!   tells it of the ready ones. Windows has none.
//! - `exit_now` ends this process: no destructor, no exit handler and no loader lock, so a plugin that hangs on one of
//!   them cannot keep the process alive.
//! - `realtime` gives the calling thread real-time priority, until the thread drops the `Realtime` it returns. On Linux
//!   it may wait, a bounded time, for a system service to give it.
//! - `CurrentWorkgroup`, the app's audio workgroup as the main thread sets it, and `Membership`, an audio thread's place
//!   in it, which `update` keeps to the one set last without allocating, freeing or waiting. Only macOS has workgroups.

// Where a macOS window goes, which is decided without a call of the OS, and so tested everywhere.
#[cfg(any(target_os = "macos", test))]
mod floating;
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod no_workgroup;
#[cfg(any(windows, target_os = "macos"))]
mod served;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use tutti_plugin_host::EditorSize;
use tutti_plugin_host::keyboard_types::{Key, KeyState, KeyboardEvent, Location, Modifiers};

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) use linux::{MainLoop, Window, Windows, pool, realtime};
#[cfg(all(target_os = "macos", feature = "in-app"))]
pub(crate) use macos::app_loop;
#[cfg(target_os = "macos")]
pub(crate) use macos::{CurrentWorkgroup, MainLoop, Membership, Window, Windows, pool, realtime};
#[cfg(all(target_os = "macos", feature = "in-app"))]
pub(crate) use macos::{app_loop, views};
#[cfg(not(target_os = "macos"))]
pub(crate) use no_workgroup::{CurrentWorkgroup, Membership};
#[cfg(unix)]
pub(crate) use unix::{Descriptor, Waker, exit_now, tell, watch};
#[cfg(windows)]
pub(crate) use windows::{
    Descriptor, MainLoop, Waker, Window, Windows, exit_now, pool, realtime, tell, watch,
};

/// What a wait brought.
pub(crate) struct Woken<K> {
    /// The descriptors that are ready, of those waited for, each with the events that happened.
    pub(crate) ready: Vec<(K, Descriptor)>,
    /// The OS may have called into a plugin during the wait: a window message, a run loop's timer.
    pub(crate) called: bool,
}

/// The name of one window, while it exists.
pub(crate) type WindowId = u64;

/// What happened to a window.
pub(crate) enum Event {
    /// Its user asked to close it. The window stays until it is dropped.
    Close,
    /// Its user, or the OS, gave it another size.
    Resized(EditorSize),
    /// The display's scale is another one (not on macOS, whose sizes are logical).
    #[cfg_attr(
        target_os = "macos",
        allow(dead_code, reason = "macOS has no scale to tell of")
    )]
    Scale(f64),
    /// It has the keyboard focus, or has lost it.
    Focus(bool),
    /// A key reached the window itself, not taken by a window inside it.
    Key(KeyboardEvent),
}

/// The server, as a wait calls it.
///
/// A plugin's own code may be on the stack at each of these: a menu or a dialog of its own runs a loop that dispatches
/// to our windows, whose timer and messages call here. So nothing done here ends an editor, an activation or a plugin;
/// that is the pass's alone, between its waits. A request that would, and every one after it, is left in the queue
/// ([`Inbox`](crate::inbox::Inbox)); a close by the user or by the plugin is recorded, and an activation that is ending
/// stays as it is, for [`Plugins::finish`](crate::plugins::Plugins::finish), which only the pass calls.
#[cfg_attr(
    all(unix, not(target_os = "macos")),
    allow(dead_code, reason = "X11 has no loop of its own that keeps the thread")
)]
pub(crate) trait Served {
    /// Takes what requests, timers and signals wait, without waiting.
    fn turn(&mut self);

    /// Something happened to `window`; true for a key the plugin took.
    fn event(&mut self, window: WindowId, event: Event) -> bool;

    /// The size `window` is to have, its user asking for `size`.
    fn sizing(&mut self, window: WindowId, size: EditorSize) -> EditorSize;
}

/// A press or release of `key`, with the modifiers held as the OS says them.
fn key_event(
    key: Key,
    down: bool,
    [shift, control, alt, meta]: [bool; 4],
    numpad: bool,
) -> KeyboardEvent {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, shift);
    modifiers.set(Modifiers::CONTROL, control);
    modifiers.set(Modifiers::ALT, alt);
    modifiers.set(Modifiers::META, meta);
    KeyboardEvent {
        state: if down { KeyState::Down } else { KeyState::Up },
        key,
        location: if numpad {
            Location::Numpad
        } else {
            Location::Standard
        },
        modifiers,
        ..KeyboardEvent::default()
    }
}

#[cfg(test)]
mod tests;
