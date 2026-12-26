//! What the server has said of one document and the app has not taken.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tutti_ara::{Counts, Error, Event, EventQueue, ModelUpdate, Notices};
use tutti_rt_lock::Mutex;

use super::factory::AssertCell;
use super::head_tail::Regions;
use tutti_plugin_wire::ara;

/// Takes one message of the server's into `mailbox`, and runs the app's playback notify function
/// for a playback request, with nothing locked.
pub(super) fn hear(
    mailbox: &Mutex<Mailbox>,
    notify: Option<&(dyn Fn() + Send + Sync)>,
    news: ara::Notify,
) {
    let requested = mailbox.lock().arrived(news);
    if requested
        && let Some(notify) = notify
        && catch_unwind(AssertUnwindSafe(notify)).is_err()
    {
        mailbox.lock().panics += 1;
    }
}

pub(super) struct Mailbox {
    /// Coalesces and drops as the controller's own queue does in process.
    queue: EventQueue,
    /// The latest counts of the server's.
    counts: Counts,
    /// The playback requests the queue had no room for.
    refused_requests: u64,
    /// The calls of the app's code that panicked in this process: its content access, its playback
    /// notify function and the drop of an audio reader.
    pub(super) panics: u64,
    /// The dropped cycles with a call that failed.
    dropped: Vec<Vec<(u32, Error)>>,
    /// The calls of each dropped cycle that failed before they were sent, until the server's say
    /// for it arrives.
    unsent: HashMap<u64, Vec<(u32, Error)>>,
    /// The destroys the server has not yet done, with the events of the object that came up
    /// meanwhile.
    destroying: Vec<(ara::Object, Vec<Event>)>,
    asserts: AssertCell,
    /// The head and tail times of the document's regions.
    pub(super) regions: Regions,
}

/// The object an event is about.
fn object(event: &Event) -> Option<ara::Object> {
    let Event::ModelUpdate(update) = event else {
        return None;
    };
    match *update {
        ModelUpdate::AudioSource { id, .. } => Some(ara::Object::Source(id)),
        ModelUpdate::AudioModification { id, .. } => Some(ara::Object::Modification(id)),
        ModelUpdate::PlaybackRegion { id, .. } => Some(ara::Object::Region(id)),
        _ => None,
    }
}

impl Mailbox {
    pub(super) fn new(
        request_capacity: Option<usize>,
        asserts: AssertCell,
        gone: Arc<AtomicBool>,
    ) -> Mailbox {
        Mailbox {
            queue: EventQueue::with_request_capacity(request_capacity.unwrap_or(0)),
            counts: Counts::default(),
            refused_requests: 0,
            panics: 0,
            dropped: Vec::new(),
            unsent: HashMap::new(),
            destroying: Vec::new(),
            asserts,
            regions: Regions::new(gone),
        }
    }

    /// Takes one message of the server's; true when it queued a playback request.
    pub(super) fn arrived(&mut self, news: ara::Notify) -> bool {
        match news {
            ara::Notify::Event(event) => {
                let request = matches!(event, Event::PlaybackRequest(_));
                return self.push(event) && request;
            }
            ara::Notify::HeadTail { cell, value } => self.regions.said(cell, value),
            ara::Notify::Refused { cell } => self.regions.remove(cell),
            ara::Notify::Notices(notices) => self.queue.push_notices(notices),
            ara::Notify::Counts(counts) => self.counts = counts,
            ara::Notify::Asserts(asserts) => *self.asserts.lock() = asserts,
            ara::Notify::Destroyed { object, destroyed } => self.destroyed(object, destroyed),
            ara::Notify::Dropped { cycle, errors } => {
                let mut errors: Vec<_> = self
                    .unsent
                    .remove(&cycle)
                    .into_iter()
                    .flatten()
                    .chain(errors)
                    .collect();
                if !errors.is_empty() {
                    errors.sort_by_key(|&(place, _)| place);
                    self.dropped.push(errors);
                }
            }
        }
        false
    }

    /// Queues `event`; false for a playback request there was no room for.
    fn push(&mut self, event: Event) -> bool {
        let queued = self.queue.push(event).is_ok();
        if !queued {
            self.refused_requests += 1;
        }
        queued
    }

    /// Records a destroy that is on its way: until the server has done it, the object's events
    /// wait.
    pub(super) fn destroying(&mut self, object: ara::Object) {
        if let ara::Object::Region(id) = object {
            self.regions.destroying(id);
        }
        self.destroying.push((object, Vec::new()));
    }

    fn destroyed(&mut self, object: ara::Object, destroyed: bool) {
        if let ara::Object::Region(id) = object {
            self.regions.destroyed(id, destroyed);
        }
        let Some(index) = self.destroying.iter().position(|(of, _)| *of == object) else {
            return;
        };
        let (_, waiting) = self.destroying.remove(index);
        if !destroyed {
            for event in waiting {
                self.push(event);
            }
            return;
        }
        match object {
            ara::Object::Source(id) => self.queue.forget_source(id),
            ara::Object::Modification(id) => self.queue.forget_modification(id),
            ara::Object::Region(id) => self.queue.forget_region(id),
        }
    }

    pub(super) fn pop(&mut self) -> Option<Event> {
        loop {
            let event = self.queue.pop()?;
            let waits = object(&event)
                .and_then(|about| self.destroying.iter_mut().find(|(of, _)| *of == about));
            match waits {
                Some((_, waiting)) => waiting.push(event),
                None => return Some(event),
            }
        }
    }

    pub(super) fn unsent(&mut self, cycle: u64, errors: Vec<(u32, Error)>) {
        self.unsent.insert(cycle, errors);
    }

    pub(super) fn take_notices(&mut self) -> (Notices, Vec<Vec<(u32, Error)>>) {
        (self.queue.take_notices(), std::mem::take(&mut self.dropped))
    }

    pub(super) fn counts(&self) -> Counts {
        let mut counts = self.counts;
        counts.playback_requests_lost.lost += self.refused_requests;
        counts.panics += self.panics;
        counts
    }
}

#[cfg(test)]
mod tests;
