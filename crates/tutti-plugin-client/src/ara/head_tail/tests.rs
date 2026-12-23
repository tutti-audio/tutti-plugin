use assert_no_alloc::{AllocDisabler, assert_no_alloc};

use super::*;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const REGION: PlaybackRegionId = PlaybackRegionId::new(1);

fn regions() -> Regions {
    Regions::new(Arc::new(AtomicBool::new(false)))
}

fn times(head: f64, tail: f64) -> Option<HeadTail> {
    HeadTail::new(Seconds::new(head), Seconds::new(tail))
}

#[test]
fn a_handle_reads_what_was_last_said_without_allocating() {
    let mut regions = regions();
    let number = regions.create(REGION);
    let handle = regions.handle(REGION).expect("a region");
    assert_eq!(handle.get(), None, "nothing said yet");
    regions.said(number, times(0.25, 0.5));
    assert_eq!(assert_no_alloc(|| handle.get()), times(0.25, 0.5));
    regions.said(number, None);
    assert_eq!(handle.get(), None);
    regions.said(number, times(1.0, 2.0));
    assert_eq!(handle.clone().get(), times(1.0, 2.0));
}

#[test]
fn a_destroyed_region_answers_nothing_from_the_call_on_unless_the_server_refuses() {
    let mut regions = regions();
    let number = regions.create(REGION);
    regions.said(number, times(1.0, 2.0));
    let handle = regions.handle(REGION).expect("a region");
    regions.destroying(REGION);
    assert_eq!(handle.get(), None);
    assert!(regions.handle(REGION).is_none());
    regions.destroyed(REGION, false);
    assert_eq!(handle.get(), times(1.0, 2.0), "the region is there still");
    regions.destroying(REGION);
    regions.destroyed(REGION, true);
    assert_eq!(handle.get(), None);
    assert!(regions.handle(REGION).is_none());
}

#[test]
fn an_id_used_again_is_another_region() {
    let mut regions = regions();
    let first = regions.create(REGION);
    regions.said(first, times(1.0, 1.0));
    let old = regions.handle(REGION).expect("a region");
    regions.destroying(REGION);
    let second = regions.create(REGION);
    regions.said(second, times(2.0, 2.0));
    let new = regions.handle(REGION).expect("a region");
    assert_eq!((old.get(), new.get()), (None, times(2.0, 2.0)));
    regions.destroyed(REGION, true);
    assert_eq!(
        regions.handle(REGION).expect("a region").get(),
        times(2.0, 2.0)
    );
}

/// The server refuses a second create of an id in use: the first region is the id's still.
#[test]
fn a_refused_create_leaves_the_region_that_has_the_id() {
    let mut regions = regions();
    let first = regions.create(REGION);
    regions.said(first, times(1.0, 1.0));
    let second = regions.create(REGION);
    regions.remove(second);
    assert_eq!(
        regions.handle(REGION).expect("a region").get(),
        times(1.0, 1.0)
    );
    regions.remove(first);
    assert!(regions.handle(REGION).is_none());
}

#[test]
fn every_handle_answers_nothing_once_the_document_or_its_server_is_gone() {
    let gone = Arc::new(AtomicBool::new(false));
    let mut regions = Regions::new(Arc::clone(&gone));
    let number = regions.create(REGION);
    regions.said(number, times(1.0, 2.0));
    let handle = regions.handle(REGION).expect("a region");
    gone.store(true, Ordering::Release);
    assert_eq!(handle.get(), None);
}
