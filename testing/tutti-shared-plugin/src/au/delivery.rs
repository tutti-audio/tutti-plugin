//! The system tells a tree's observers of a change a while after it is made, on a queue of the tree's own. A change the
//! unit makes by itself returns once the observers have been told, so that a host has it when the call that led to it
//! returns.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2_audio_toolbox::{AUParameterAutomationEvent, AUParameterTree};

/// The stamp of the last change made, in place of a host time.
static STAMPS: AtomicU64 = AtomicU64::new(0);

/// A stamp no other change has, later than each before it.
pub(super) fn stamp() -> u64 {
    STAMPS.fetch_add(1, Ordering::Relaxed) + 1
}

/// Runs `change`, which changes parameters of `tree` and stamps each change with [`stamp`], and returns once every
/// observer of the tree has been told of the last.
///
/// An observer added here comes after every one the host has, and the system tells the observers of a change in the
/// order they were added.
pub(super) fn delivered(tree: &AUParameterTree, change: impl FnOnce()) {
    let (told, hears) = mpsc::channel();
    let observer = RcBlock::new(
        move |count: isize, events: NonNull<AUParameterAutomationEvent>| {
            let count = usize::try_from(count).unwrap_or(0);
            // SAFETY: the system passes `count` events, which live for the call.
            for event in unsafe { std::slice::from_raw_parts(events.as_ptr(), count) } {
                let _ = told.send(event.hostTime);
            }
        },
    );
    // SAFETY: the block holds a sender, which any thread may use; the tree copies it.
    let token =
        unsafe { tree.tokenByAddingParameterAutomationObserver(RcBlock::as_ptr(&observer)) };
    let before = STAMPS.load(Ordering::Relaxed);
    change();
    let last = STAMPS.load(Ordering::Relaxed);
    if last > before {
        // The wait is for the system's delivery; the limit only guards a hang.
        while hears
            .recv_timeout(Duration::from_secs(30))
            .expect("the system tells a tree's observers of a change")
            < last
        {}
    }
    // SAFETY: the token the tree gave.
    unsafe { tree.removeParameterObserver(token) };
}
