//! What a slot and its processors hand each other, and who has it at the moment.

use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

#[cfg(loom)]
use loom::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};

use tutti_buffers::MaxBlock;
use tutti_rt_notify::Notifier;
use tutti_units::{Frame, Latency, Samples, Tail};

use crate::pedals::Pedals;

/// A number of the calling thread that no other thread has, and that is not 0. It never
/// allocates.
fn thread_number() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    thread_local! {
        static NUMBER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    NUMBER.with(|number| {
        if number.get() == 0 {
            number.set(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        }
        number.get()
    })
}

/// The events that processors keep for a later block, as far as the others have to know of them:
/// none is lost without a trace when another processor plays before its own one has.
pub(crate) struct Unsent {
    /// The processor that has events waiting, in the upper half, and how many, in the lower; or 0.
    waiting: AtomicU64,
    /// The newest notes epoch that any of them was kept in.
    epoch: AtomicU64,
    /// Those that no block will give the plugin, until a block has put the plugin at rest.
    left: AtomicU64,
    /// Those that were dropped, in all.
    dropped: AtomicU64,
    /// The notes are over for what was left, and no block has put the plugin at rest yet.
    is_rest_due: AtomicBool,
}

const COUNT: u64 = 0xffff_ffff;

/// The processor's number as `Unsent::waiting` has it.
fn owner(processor: u64) -> u64 {
    processor & COUNT
}

impl Unsent {
    pub(crate) fn new() -> Unsent {
        Unsent {
            waiting: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
            left: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            is_rest_due: AtomicBool::new(false),
        }
    }

    /// `processor` keeps `count` more events, of the notes epoch `epoch`. Returns `false` when a
    /// newer processor has events waiting: these are then left, and no block of this one gives
    /// them to the plugin.
    pub(crate) fn add(&self, processor: u64, count: usize, epoch: u64) -> bool {
        let me = owner(processor);
        let count = u64::try_from(count).unwrap_or(COUNT).min(COUNT);
        // Seen by whoever sees the count. A processor can come late with an older epoch, which
        // is not to hide a newer one.
        self.epoch.fetch_max(epoch, Ordering::AcqRel);
        let mut now = self.waiting.load(Ordering::Acquire);
        loop {
            let (theirs, waiting) = (now >> 32, now & COUNT);
            if theirs > me {
                self.left.fetch_add(count, Ordering::AcqRel);
                return false;
            }
            let mine = if theirs == me { waiting } else { 0 };
            let new = (me << 32) | mine.saturating_add(count).min(COUNT);
            match self
                .waiting
                .compare_exchange(now, new, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    if theirs != me {
                        self.left.fetch_add(waiting, Ordering::AcqRel);
                    }
                    return true;
                }
                Err(other) => now = other,
            }
        }
    }

    pub(crate) fn set_rest_due(&self) {
        self.is_rest_due.store(true, Ordering::Release);
    }

    /// Whether the plugin is to be put at rest before what comes next, since the last call.
    pub(crate) fn take_rest_due(&self) -> bool {
        self.is_rest_due.swap(false, Ordering::AcqRel)
    }

    /// `processor` has the plugin, or a gap: its own events no longer wait, and those of an
    /// older one are left. A newer one's stay as they are. Returns whether its own were still
    /// waiting.
    pub(crate) fn take(&self, processor: u64) -> bool {
        let me = owner(processor);
        let mut now = self.waiting.load(Ordering::Acquire);
        loop {
            if now >> 32 > me {
                return false;
            }
            match self
                .waiting
                .compare_exchange(now, 0, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(other) => now = other,
            }
        }
        let is_mine = now >> 32 == me;
        if !is_mine {
            self.left.fetch_add(now & COUNT, Ordering::AcqRel);
        }
        is_mine
    }

    /// Counts those that were left since the last call as dropped. Returns the notes epoch they
    /// were kept in, if there are any: a plugin still in it is to be put at rest.
    pub(crate) fn drop_left(&self) -> Option<u64> {
        let left = self.left.swap(0, Ordering::AcqRel);
        self.count_dropped(left);
        (left > 0).then(|| self.epoch.load(Ordering::Acquire))
    }

    pub(crate) fn count_dropped(&self, events: u64) {
        // Relaxed: one number that only grows.
        self.dropped.fetch_add(events, Ordering::Relaxed);
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// What the two sides tell each other beside the lock of the processor.
pub(crate) struct BlockFlags {
    /// The thread that has a block now, or 0.
    block_thread: AtomicU64,
    /// The control side found a block in its way, and is to be woken when it is gone.
    is_control_waiting: AtomicBool,
    /// A block has taken knob values and not yet sent them to the plugin.
    is_value_on_way: AtomicBool,
    /// A block went with values it had taken and not sent, and could not mark them itself.
    is_value_dropped: AtomicBool,
}

impl BlockFlags {
    pub(crate) fn new() -> BlockFlags {
        BlockFlags {
            block_thread: AtomicU64::new(0),
            is_control_waiting: AtomicBool::new(false),
            is_value_on_way: AtomicBool::new(false),
            is_value_dropped: AtomicBool::new(false),
        }
    }

    /// The calling thread has a block from here to [`end_block`](Self::end_block).
    pub(crate) fn begin_block(&self) {
        // Relaxed: a thread only asks whether it is this one, and it wrote that itself.
        self.block_thread.store(thread_number(), Ordering::Relaxed);
    }

    /// The block is gone, and its lock with it. Returns whether the control side waits for that.
    pub(crate) fn end_block(&self) -> bool {
        // Pairs with the fence of `wait_for_block`: either that try finds the lock free, or
        // this sees that it waits.
        fence(Ordering::SeqCst);
        self.is_control_waiting.swap(false, Ordering::Relaxed)
    }

    /// Says the block is no longer the calling thread's, before its lock goes.
    pub(crate) fn leave_block(&self) {
        self.block_thread.store(0, Ordering::Relaxed);
    }

    /// Whether the calling thread has a block.
    pub(crate) fn has_block_here(&self) -> bool {
        self.block_thread.load(Ordering::Relaxed) == thread_number()
    }

    /// The control side wants to be woken by the next block that goes. It tries the lock once
    /// more after this.
    pub(crate) fn wait_for_block(&self) {
        self.is_control_waiting.store(true, Ordering::Relaxed);
        fence(Ordering::SeqCst);
    }

    /// Under the knobs' lock, which the control side holds while it asks.
    pub(crate) fn set_value_on_way(&self) {
        self.is_value_on_way.store(true, Ordering::Relaxed);
    }

    /// After the values were sent to the plugin, or marked as turned again.
    ///
    /// Release: who reads `false` sees the send, so what it gives from then on is the newer.
    pub(crate) fn clear_value_on_way(&self) {
        self.is_value_on_way.store(false, Ordering::Release);
    }

    pub(crate) fn is_value_on_way(&self) -> bool {
        self.is_value_on_way.load(Ordering::Acquire)
    }

    pub(crate) fn set_value_dropped(&self) {
        self.is_value_dropped.store(true, Ordering::Release);
    }

    pub(crate) fn has_value_dropped(&self) -> bool {
        self.is_value_dropped.load(Ordering::Acquire)
    }

    pub(crate) fn take_value_dropped(&self) -> bool {
        self.is_value_dropped.swap(false, Ordering::Acquire)
    }
}

/// What belongs to one activation, and moves with it.
pub(crate) struct PlayingProcessor<B> {
    pub(crate) processor: B,
    pub(crate) latency: Latency,
    pub(crate) max_block: MaxBlock,
    pub(crate) steady_time: Frame,
    /// The same plugin was activated again, and may have kept what sounded: its first block
    /// brings it to rest.
    pub(crate) needs_rest: bool,
}

/// What the lock has.
pub(crate) struct ProcessorPlace<B> {
    /// With `is_there` false, what is here is of an instance that is gone, still to be dropped.
    pub(crate) playing: Option<PlayingProcessor<B>>,
    /// Differs for each instance that was put here.
    pub(crate) instance: u64,
    /// Of the instance, over its activations.
    pub(crate) pedals: Pedals,
}

/// [`Handover::heard`] before any block of any processor, gap or not.
pub(crate) const NOT_YET: u64 = u64::MAX;

/// [`Tail::Unbounded`] as [`Handover::set_tail`] has it.
const FOREVER: u64 = u64::MAX - 1;

pub(crate) struct Handover<B> {
    place: Mutex<ProcessorPlace<B>>,
    pub(crate) flags: BlockFlags,
    pub(crate) unsent: Unsent,
    /// The highest number of a processor that has begun a block, or 0. `Relaxed`: the lock orders
    /// what depends on it.
    pub(crate) newest: AtomicU64,
    /// Differs once the ports or the layout are others. Raised under the lock.
    pub(crate) shape: AtomicU64,
    pub(crate) notes_epoch: AtomicU64,
    /// Raised when a restore or a preset has *answered*, also with an error: until then it
    /// overwrites what a block pushes.
    pub(crate) values_epoch: AtomicU64,
    /// The instance that was heard at the last block, 0 after a gap, or [`NOT_YET`] before any
    /// block. It is what a new processor goes on from. `Relaxed`: a hint that stands for itself, and the lock orders the
    /// blocks that play.
    pub(crate) heard: AtomicU64,
    /// The tail of the instance that plays: see [`Handover::tail`].
    tail: AtomicU64,
    /// An instance is in the place and plays. It is also cleared without the lock, so that a
    /// block in the way does not keep an instance that is gone.
    pub(crate) is_there: AtomicBool,
    /// How often the control side had something for a block.
    pub(crate) raised: AtomicU64,
    /// Wakes whoever polls the slot.
    pub(crate) notifier: Notifier,
}

impl<B> Handover<B> {
    pub(crate) fn new(notifier: Notifier) -> Handover<B> {
        Handover {
            place: Mutex::new(ProcessorPlace {
                playing: None,
                instance: 0,
                pedals: Pedals::default(),
            }),
            flags: BlockFlags::new(),
            unsent: Unsent::new(),
            newest: AtomicU64::new(0),
            shape: AtomicU64::new(0),
            notes_epoch: AtomicU64::new(0),
            values_epoch: AtomicU64::new(0),
            heard: AtomicU64::new(NOT_YET),
            tail: AtomicU64::new(u64::MAX),
            is_there: AtomicBool::new(false),
            raised: AtomicU64::new(1),
            notifier,
        }
    }

    /// Waits for the block that has the processor, if one does: never on the audio thread.
    pub(crate) fn lock(&self) -> MutexGuard<'_, ProcessorPlace<B>> {
        self.place.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` while another has it. It never waits.
    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, ProcessorPlace<B>>> {
        match self.place.try_lock() {
            Ok(place) => Some(place),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Puts `new` in the place, which the caller has locked, and gives what was there.
    pub(crate) fn put(
        &self,
        place: &mut ProcessorPlace<B>,
        new: Option<PlayingProcessor<B>>,
    ) -> Option<PlayingProcessor<B>> {
        self.is_there.store(new.is_some(), Ordering::Relaxed);
        if new.is_some() {
            place.instance += 1;
            self.begin_epochs();
            self.wake_blocks();
        }
        std::mem::replace(&mut place.playing, new)
    }

    /// The plugin's notes are over, and its values may not be those that were pushed.
    pub(crate) fn begin_epochs(&self) {
        self.notes_epoch.fetch_add(1, Ordering::Relaxed);
        self.values_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts the events that were left as dropped. If the plugin still has the notes they were
    /// for, these are over from now: the epoch moves, and the next block puts the plugin at
    /// rest. Whoever has a block or a gap of the processor that plays calls this before it takes
    /// an event, so that what is pushed to it is of the new epoch.
    pub(crate) fn end_what_was_left(&self) {
        if self.unsent.drop_left() == Some(self.notes_epoch.load(Ordering::Relaxed)) {
            self.notes_epoch.fetch_add(1, Ordering::Relaxed);
            self.unsent.set_rest_due();
        }
    }

    /// After what a block is to find is there: a block that sees this finds it.
    pub(crate) fn wake_blocks(&self) {
        self.raised.fetch_add(1, Ordering::Release);
    }

    /// The tail as the control side last heard it.
    pub(crate) fn tail(&self) -> Tail {
        // Relaxed: one number that stands for itself.
        match self.tail.load(Ordering::Relaxed) {
            u64::MAX => Tail::Unknown,
            FOREVER => Tail::Unbounded,
            0 => Tail::None,
            frames => Tail::Finite(Samples::new(usize::try_from(frames).unwrap_or(usize::MAX))),
        }
    }

    pub(crate) fn set_tail(&self, tail: Tail) {
        let number = match tail {
            Tail::None => 0,
            Tail::Finite(frames) => u64::try_from(frames.get()).unwrap_or(FOREVER - 1),
            Tail::Unbounded => FOREVER,
            Tail::Unknown => u64::MAX,
        };
        self.tail.store(number, Ordering::Relaxed);
    }

    pub(crate) fn values_answered(&self) {
        self.values_epoch.fetch_add(1, Ordering::Release);
        self.wake_blocks();
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc;
    use loom::sync::atomic::AtomicUsize;
    use loom::thread;

    use super::*;

    /// A block goes while the control side finds it in its way: the control side gets in at its
    /// second try, or the block sees that it waits.
    #[test]
    fn a_control_side_that_waits_for_a_block_is_not_forgotten() {
        loom::model(|| {
            let flags = Arc::new(BlockFlags::new());
            // 1 while the block has the lock.
            let lock = Arc::new(AtomicUsize::new(1));
            let block = {
                let (flags, lock) = (Arc::clone(&flags), Arc::clone(&lock));
                thread::spawn(move || {
                    lock.store(0, Ordering::Release);
                    flags.end_block()
                })
            };
            flags.wait_for_block();
            let is_free = lock.load(Ordering::Acquire) == 0;
            let is_woken = block.join().expect("the block");
            assert!(is_free || is_woken);
        });
    }

    /// Who finds no value on its way sees that it was sent.
    #[test]
    fn a_value_that_is_not_on_its_way_was_sent() {
        loom::model(|| {
            let flags = Arc::new(BlockFlags::new());
            let sent = Arc::new(AtomicUsize::new(0));
            flags.set_value_on_way();
            let block = {
                let (flags, sent) = (Arc::clone(&flags), Arc::clone(&sent));
                thread::spawn(move || {
                    sent.store(1, Ordering::Relaxed);
                    flags.clear_value_on_way();
                })
            };
            if !flags.is_value_on_way() {
                assert_eq!(sent.load(Ordering::Relaxed), 1);
            }
            block.join().expect("the block");
        });
    }

    /// An older processor ends its block with events of it not given, while a newer one, in a gap,
    /// keeps one of its own: every event waits or is left, once.
    #[test]
    fn an_event_that_two_processors_keep_is_counted_once() {
        loom::model(|| {
            let unsent = Arc::new(Unsent::new());
            let older = {
                let unsent = Arc::clone(&unsent);
                thread::spawn(move || unsent.add(1, 3, 0))
            };
            assert!(unsent.add(2, 1, 0));
            let is_kept = older.join().expect("the older one");
            // The newer one plays: its own wait no more.
            assert!(unsent.take(2));
            assert!(unsent.drop_left().is_some());
            assert_eq!(unsent.dropped(), 3, "kept by the older one: {is_kept}");
        });
    }

    /// A processor takes the plugin while an older one keeps an event: it is left now or at the
    /// next block, and is not lost.
    #[test]
    fn an_event_kept_as_another_takes_the_plugin_is_not_lost() {
        loom::model(|| {
            let unsent = Arc::new(Unsent::new());
            let older = {
                let unsent = Arc::clone(&unsent);
                thread::spawn(move || unsent.add(1, 1, 0))
            };
            unsent.take(2);
            unsent.drop_left();
            older.join().expect("the older one");
            unsent.take(2);
            unsent.drop_left();
            assert_eq!(unsent.dropped(), 1);
        });
    }

    /// A processor that comes late keeps an event of an older notes epoch while a newer one
    /// keeps one: what is left is still known to be of the newer epoch.
    #[test]
    fn a_late_processor_does_not_hide_the_newer_epoch() {
        loom::model(|| {
            let unsent = Arc::new(Unsent::new());
            let older = {
                let unsent = Arc::clone(&unsent);
                thread::spawn(move || unsent.add(1, 1, 0))
            };
            unsent.add(2, 1, 1);
            older.join().expect("the older one");
            unsent.take(3);
            assert_eq!(unsent.drop_left(), Some(1));
        });
    }

    /// An older processor's gap takes nothing of a newer one's.
    #[test]
    fn an_older_processor_leaves_a_newer_ones_events() {
        loom::model(|| {
            let unsent = Arc::new(Unsent::new());
            let older = {
                let unsent = Arc::clone(&unsent);
                thread::spawn(move || unsent.take(1))
            };
            assert!(unsent.add(2, 1, 0));
            assert!(!older.join().expect("the older one"));
            assert!(unsent.take(2));
            assert_eq!(unsent.drop_left(), None);
        });
    }
}
