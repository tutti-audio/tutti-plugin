//! Ending an audio thread between two blocks.

#[cfg(loom)]
use loom::sync::atomic::{AtomicU8, Ordering};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicU8, Ordering};

const IN_BLOCK: u8 = 1;
const ASKED: u8 = 2;

/// Whether an audio thread is in a block, and whether another thread has asked it to stop: a
/// block in progress is answered first. Nothing here waits.
#[derive(Debug)]
pub struct BlockStop(AtomicU8);

impl BlockStop {
    /// Between blocks, and not asked to stop.
    #[allow(
        clippy::new_without_default,
        reason = "loom's atomic has no const constructor"
    )]
    pub fn new() -> BlockStop {
        BlockStop(AtomicU8::new(0))
    }

    /// As [`new`](Self::new), for the next audio thread, once no other uses this.
    pub fn reset(&self) {
        self.0.store(0, Ordering::Release);
    }

    /// The audio thread has a block.
    pub fn begin_block(&self) {
        self.0.fetch_or(IN_BLOCK, Ordering::AcqRel);
    }

    /// The audio thread has answered its block. True when it is to stop.
    pub fn end_block(&self) -> bool {
        self.0.fetch_and(!IN_BLOCK, Ordering::AcqRel) & ASKED != 0
    }

    /// Asks the audio thread to stop. True when it is in no block, so that the caller has to wake
    /// it from its wait; otherwise [`end_block`](Self::end_block) tells it.
    pub fn ask(&self) -> bool {
        self.0.fetch_or(ASKED, Ordering::AcqRel) & IN_BLOCK == 0
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc;
    use loom::thread;

    use super::BlockStop;

    /// One of the two learns of the stop: the audio thread at the end of its block, or the caller,
    /// which then wakes it.
    #[test]
    fn a_stop_is_not_lost_at_the_end_of_a_block() {
        loom::model(|| {
            let stop = Arc::new(BlockStop::new());
            let audio = {
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    stop.begin_block();
                    stop.end_block()
                })
            };
            let is_to_wake = stop.ask();
            let is_told = audio.join().expect("the block ends");
            assert!(is_told || is_to_wake);
        });
    }
}
