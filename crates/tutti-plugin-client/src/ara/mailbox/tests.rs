use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use tutti_plugin_wire as wire;

use tutti_ara::PlaybackRequest;

use super::*;
use crate::ara::factory::AssertCell;

fn mailbox(capacity: usize) -> Arc<Mutex<Mailbox>> {
    let asserts = AssertCell::default();
    let mailbox = Mailbox::new(Some(capacity), asserts, Arc::new(AtomicBool::new(false)));
    Arc::new(Mutex::new(mailbox))
}

fn request() -> Vec<u8> {
    let event = ara::Notify::Event(Event::PlaybackRequest(PlaybackRequest::Start));
    wire::encode("test", &event).expect("encoded")
}

#[test]
fn the_wake_runs_for_a_queued_playback_request_with_nothing_locked() {
    let mailbox = mailbox(1);
    let runs = Arc::new(AtomicUsize::new(0));
    let (seen, within) = (Arc::clone(&runs), Arc::clone(&mailbox));
    let wake = move || {
        assert!(within.try_lock().is_ok(), "the mailbox is locked");
        seen.fetch_add(1, Ordering::Relaxed);
    };
    hear(&mailbox, Some(&wake), &request());
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    // The queue of one is full: nothing was queued, so there is nothing to wake for.
    hear(&mailbox, Some(&wake), &request());
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    let other = ara::Notify::Event(Event::DocumentDataChanged);
    let other = wire::encode("test", &other).expect("encoded");
    hear(&mailbox, Some(&wake), &other);
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    assert_eq!(lock(&mailbox).panicked, 0);
}

#[test]
fn a_wake_that_panics_is_counted() {
    let mailbox = mailbox(4);
    hear(&mailbox, Some(&|| panic!("a test's wake")), &request());
    assert_eq!(lock(&mailbox).panicked, 1);
}
