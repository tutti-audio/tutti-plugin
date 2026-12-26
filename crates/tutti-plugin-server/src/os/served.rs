//! The server as the OS reaches it from inside its own calls, on Windows and macOS: a window
//! procedure or a delegate runs while the main thread waits, and has to be answered there.
//!
//! The server is lent for the length of a wait ([`during`]), on that thread. A call of the OS's
//! finds it there and takes it for as long as it uses it, so that a call made meanwhile, from
//! inside a plugin among them, finds none: what it says is queued, and the server reads it after
//! ([`queued`]).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ptr::NonNull;

use tutti_plugin_host::EditorSize;

use crate::os::{Event, Served, WindowId};

thread_local! {
    static SERVED: Cell<Option<NonNull<dyn Served>>> = const { Cell::new(None) };
    static QUEUE: RefCell<VecDeque<(WindowId, Event)>> = const { RefCell::new(VecDeque::new()) };
}

/// Puts back what was lent, also past a panic.
struct Restore(Option<NonNull<dyn Served>>);

impl Drop for Restore {
    fn drop(&mut self) {
        SERVED.set(self.0);
    }
}

/// Runs `body` with `served` answering what the OS asks of the windows meanwhile.
pub(super) fn during<R>(served: &mut dyn Served, body: impl FnOnce() -> R) -> R {
    let served: NonNull<dyn Served + '_> = NonNull::from(served);
    // SAFETY: only the lifetime changes. The pointer is in `SERVED` while this call runs and no longer (`Restore`), and
    // `served` stays borrowed for the call, which does not use it.
    let served: NonNull<dyn Served> = unsafe { std::mem::transmute(served) };
    let _restore = Restore(SERVED.replace(Some(served)));
    body()
}

/// Runs `body` with no server to be found: what the OS says of the server's own calls is queued.
pub(super) fn without<R>(body: impl FnOnce() -> R) -> R {
    let _restore = Restore(SERVED.take());
    body()
}

/// Runs `f` on the server, when this thread has one to give.
fn with<R>(f: impl FnOnce(&mut dyn Served) -> R) -> Option<R> {
    let mut served = SERVED.take()?;
    let _restore = Restore(Some(served));
    // SAFETY: `during` lent it for longer than this call, and it is out of `SERVED` while the reference lives, so there
    // is no other.
    Some(f(unsafe { served.as_mut() }))
}

/// The server's turn, when it can be taken.
pub(super) fn turn() {
    with(|served| served.turn());
}

/// Tells the server of `event`; true for a key the plugin took.
pub(super) fn deliver(window: WindowId, event: Event) -> bool {
    let mut event = Some(event);
    let told = with(|served| {
        event
            .take()
            .is_some_and(|event| served.event(window, event))
    });
    if let Some(event) = event {
        QUEUE.with_borrow_mut(|queue| queue.push_back((window, event)));
    }
    told.unwrap_or(false)
}

/// The size `window` is to have for `size`, when the server can be asked.
pub(super) fn sizing(window: WindowId, size: EditorSize) -> Option<EditorSize> {
    with(|served| served.sizing(window, size))
}

pub(super) fn queued() -> Option<(WindowId, Event)> {
    QUEUE.with_borrow_mut(VecDeque::pop_front)
}
