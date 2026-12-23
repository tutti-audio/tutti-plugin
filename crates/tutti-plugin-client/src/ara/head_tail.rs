//! The client's copy of the playback regions' head and tail times, which the server sends as the plugin's change.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_ara::{HeadTail, PlaybackRegionId};
use tutti_rt_scope::ControlDrop;
use tutti_rt_seqlock::{SeqLockReader, SeqLockWriter};
use tutti_units::Seconds;

/// What the handles of one region read.
struct Shared {
    /// Whether the region has not been destroyed.
    live: AtomicBool,
    /// Set once the document, or its server, is gone.
    gone: Arc<AtomicBool>,
    /// Head and tail, in seconds; not a number for an answer the header does not allow.
    times: SeqLockReader<[f64; 2]>,
}

/// The handle a render thread has for one playback region's [`HeadTail`]: `tutti_ara::HeadTailTimes` over a server.
///
/// Made by [`DocumentController::head_tail_times`](crate::DocumentController::head_tail_times). [`get`](Self::get)
/// reads this process's copy: it takes no lock, waits for nothing and allocates nothing. The server asks the plugin
/// for every region after each edit cycle, and for those the plugin reports changed, and sends what differs ahead of
/// the answer. It is `Send + Sync`.
///
/// **Clone and drop it on the control side** and give the render thread a reference, as in process: the last drop
/// frees the copy (a drop inside a realtime scope panics in a debug build).
pub struct HeadTailTimes {
    shared: Arc<Shared>,
    _control: ControlDrop<HeadTailTimes>,
}

impl HeadTailTimes {
    fn new(shared: Arc<Shared>) -> HeadTailTimes {
        HeadTailTimes {
            shared,
            _control: ControlDrop::new(),
        }
    }

    /// The region's head and tail time as last heard from the plugin.
    ///
    /// `None` until the server has said it (the reply of the cycle that made the region comes after), from the call
    /// that destroys the region on, once the document is closed or the server has ended, and for an answer of the
    /// plugin's that the header does not allow. A render during an edit may see the times of before it.
    ///
    /// It can also answer `None` once while new values are being written: it copies them up to 64 times, and gives up
    /// when every copy ran into the write, as when the writing thread is preempted in the middle of one. A render
    /// thread keeps the last times it read and goes on with those; whether its region is still there is the app's to
    /// know, which destroys it.
    #[must_use]
    pub fn get(&self) -> Option<HeadTail> {
        let shared = &self.shared;
        if shared.gone.load(Ordering::Acquire) || !shared.live.load(Ordering::Acquire) {
            return None;
        }
        let [head, tail] = shared.times.read()?;
        HeadTail::new(Seconds::new(head), Seconds::new(tail))
    }
}

impl Clone for HeadTailTimes {
    fn clone(&self) -> HeadTailTimes {
        HeadTailTimes::new(Arc::clone(&self.shared))
    }
}

impl fmt::Debug for HeadTailTimes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeadTailTimes").finish_non_exhaustive()
    }
}

struct Region {
    id: PlaybackRegionId,
    /// A destroy of it is on its way to the server.
    destroying: bool,
    writer: SeqLockWriter<[f64; 2]>,
    shared: Arc<Shared>,
}

/// One document's regions, by the numbers the client gave them. It has a region from the call that creates it until
/// the server has destroyed it, or has refused to create it.
pub(super) struct Regions {
    by_number: HashMap<u64, Region>,
    /// The numbers of each id, oldest first: more than one while a destroy is on its way.
    by_id: HashMap<PlaybackRegionId, Vec<u64>>,
    last: u64,
    gone: Arc<AtomicBool>,
}

impl Regions {
    pub(super) fn new(gone: Arc<AtomicBool>) -> Regions {
        Regions {
            by_number: HashMap::new(),
            by_id: HashMap::new(),
            last: 0,
            gone,
        }
    }

    /// The number of a region that is being created. An id that is in use has two until the server has refused the
    /// second.
    pub(super) fn create(&mut self, id: PlaybackRegionId) -> u64 {
        self.last += 1;
        let writer = SeqLockWriter::new();
        let shared = Arc::new(Shared {
            live: AtomicBool::new(true),
            gone: Arc::clone(&self.gone),
            times: writer.reader(),
        });
        let region = Region {
            id,
            destroying: false,
            writer,
            shared,
        };
        self.by_number.insert(self.last, region);
        self.by_id.entry(id).or_default().push(self.last);
        self.last
    }

    /// The oldest number of `id` that is, or is not, on its way to being destroyed.
    fn find(&self, id: PlaybackRegionId, destroying: bool) -> Option<u64> {
        let numbers = self.by_id.get(&id)?;
        numbers.iter().copied().find(|number| {
            self.by_number
                .get(number)
                .is_some_and(|region| region.destroying == destroying)
        })
    }

    fn live(&self, id: PlaybackRegionId) -> Option<&Region> {
        self.by_number.get(&self.find(id, false)?)
    }

    pub(super) fn handle(&self, id: PlaybackRegionId) -> Option<HeadTailTimes> {
        let region = self.live(id)?;
        Some(HeadTailTimes::new(Arc::clone(&region.shared)))
    }

    /// A destroy of `id` is made: its handles answer `None` from here on.
    pub(super) fn destroying(&mut self, id: PlaybackRegionId) {
        if let Some(number) = self.find(id, false)
            && let Some(region) = self.by_number.get_mut(&number)
        {
            region.destroying = true;
            region.shared.live.store(false, Ordering::Release);
        }
    }

    /// The server has destroyed `id`, or refused to.
    pub(super) fn destroyed(&mut self, id: PlaybackRegionId, destroyed: bool) {
        let Some(number) = self.find(id, true) else {
            return;
        };
        if destroyed {
            self.remove(number);
        } else if let Some(region) = self.by_number.get_mut(&number) {
            region.destroying = false;
            region.shared.live.store(true, Ordering::Release);
        }
    }

    /// The region numbered `number` was not created, or is gone.
    pub(super) fn remove(&mut self, number: u64) {
        let Some(region) = self.by_number.remove(&number) else {
            return;
        };
        region.shared.live.store(false, Ordering::Release);
        if let Some(numbers) = self.by_id.get_mut(&region.id) {
            numbers.retain(|&other| other != number);
            if numbers.is_empty() {
                self.by_id.remove(&region.id);
            }
        }
    }

    /// What the plugin now says of the region numbered `number`.
    pub(super) fn said(&mut self, number: u64, value: Option<HeadTail>) {
        if let Some(region) = self.by_number.get_mut(&number) {
            let times = value.map_or([f64::NAN; 2], |value| {
                [value.head().get(), value.tail().get()]
            });
            region.writer.write(times);
        }
    }
}

#[cfg(test)]
mod tests;
