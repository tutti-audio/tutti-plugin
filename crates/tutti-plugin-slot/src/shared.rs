//! What the slot and its processors have in common.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};

use tutti_rt_notify::Notifier;
use tutti_units::{Frame, Latency};

/// What belongs to one activation, and moves with it.
pub(crate) struct Playing<B> {
    pub(crate) processor: B,
    pub(crate) latency: Latency,
    pub(crate) steady_time: Frame,
}

pub(crate) struct Shared<B> {
    playing: Mutex<Option<Playing<B>>>,
    /// The highest number of a processor that has begun a block, or 0. `Relaxed`: the lock orders
    /// what depends on it.
    pub(crate) newest: AtomicU64,
    /// Differs once the ports or the parameters are others. Raised while nothing is in `playing`.
    pub(crate) shape: AtomicU64,
    pub(crate) notes_epoch: AtomicU64,
    /// Raised when a restore or a preset has *answered*, also with an error: until then it
    /// overwrites what a block pushes.
    pub(crate) values_epoch: AtomicU64,
    /// An instance is in `playing`. Written under its lock.
    pub(crate) is_there: AtomicBool,
    /// How often the control side had something for a block.
    pub(crate) raised: AtomicU64,
    /// The app's wake, once it asked for one.
    pub(crate) notifier: OnceLock<Notifier>,
}

impl<B> Shared<B> {
    pub(crate) fn new() -> Shared<B> {
        Shared {
            playing: Mutex::new(None),
            newest: AtomicU64::new(0),
            shape: AtomicU64::new(0),
            notes_epoch: AtomicU64::new(0),
            values_epoch: AtomicU64::new(0),
            is_there: AtomicBool::new(false),
            raised: AtomicU64::new(1),
            notifier: OnceLock::new(),
        }
    }

    /// The one door for a processor, in and out.
    pub(crate) fn put(&self, new: Option<Playing<B>>) -> Option<Playing<B>> {
        let mut playing = self.playing.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_there.store(new.is_some(), Ordering::Relaxed);
        if new.is_some() {
            self.begin_epochs();
            self.wake_blocks();
        }
        std::mem::replace(&mut *playing, new)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Option<Playing<B>>> {
        self.playing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` while another thread has it. It never waits.
    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, Option<Playing<B>>>> {
        match self.playing.try_lock() {
            Ok(playing) => Some(playing),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// The plugin's notes are over, and its values may not be those that were pushed.
    pub(crate) fn begin_epochs(&self) {
        self.notes_epoch.fetch_add(1, Ordering::Relaxed);
        self.values_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// After what a block is to find is there: a block that sees this finds it.
    pub(crate) fn wake_blocks(&self) {
        self.raised.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn values_answered(&self) {
        self.values_epoch.fetch_add(1, Ordering::Release);
        self.wake_blocks();
    }
}
