//! When the audio thread wakes the main thread after blocks.
//!
//! A block that left something for the controller wakes it at once when the last wake is at least
//! [`GAP`] of audio old. Otherwise what was left goes with the next wake: once [`GAP`] of audio has
//! run, or once [`GAP`] has passed without a block. Automation leaves something in every block, so
//! this bounds the main thread's work. A block that changed a gesture, and a flush that left
//! something, wake at once. What a plugin raises itself runs its own wake.
//!
//! A plugin also changes things without saying so, which only a take on the main thread reads: a
//! VST 3 tail, and the controller's counts of calls the plugin made wrongly. For those the main
//! thread is woken once in [`EVERY`] of audio while blocks run, and once when [`EVERY`] has passed
//! without one.

use std::time::Duration;

use tutti_units::SampleRate;

/// The least audio between two wakes for what blocks leave, and the longest that waits once blocks
/// stop.
const GAP: Duration = Duration::from_millis(10);

/// The longest what a plugin changes without saying so waits, in audio while blocks run and in time
/// once they stop.
const EVERY: Duration = Duration::from_millis(100);

/// How long a wait for a request is when no block has run since the last wake. Nothing runs out:
/// the client's end of the exchange going away is what ends the thread.
const IDLE: Duration = Duration::from_secs(3600);

/// What the audio thread has run since it last woke the main thread. It allocates nothing and reads
/// no clock.
pub(super) struct Wakes {
    /// [`GAP`] in frames.
    gap: usize,
    /// [`EVERY`] in frames.
    every: usize,
    /// The frames of the blocks since the last wake, and at least `gap` once [`GAP`] has passed
    /// without one.
    since: usize,
    /// A block has run since the last wake.
    ran: bool,
    /// A block since the last wake left something for the controller.
    left: bool,
}

impl Wakes {
    pub(super) fn new(rate: SampleRate) -> Wakes {
        let frames = |time: Duration| (rate.get() * time.as_secs_f64()) as usize;
        let gap = frames(GAP);
        Wakes {
            gap,
            every: frames(EVERY),
            since: gap,
            ran: false,
            left: false,
        }
    }

    /// A request of `frames` frames has run, which `left` something for the controller and changed
    /// a `gesture` or not. Whether to wake the main thread now.
    pub(super) fn block(&mut self, left: bool, gesture: bool, frames: usize) -> bool {
        // A flush has no frames and counts as one, so that a run of them comes to a wake too.
        self.since = self.since.saturating_add(frames.max(1));
        self.ran = true;
        self.left |= left;
        // A flush has no audio to wait by.
        let due = self.left && (self.since >= self.gap || frames == 0);
        if gesture || due || self.since >= self.every {
            return self.wake();
        }
        false
    }

    /// How long to wait for the next request.
    pub(super) fn wait(&self) -> Duration {
        if self.since < self.gap {
            GAP
        } else if self.ran {
            EVERY
        } else {
            IDLE
        }
    }

    /// No request came in [`wait`](Self::wait). Whether to wake the main thread.
    pub(super) fn quiet(&mut self) -> bool {
        if self.left {
            return self.wake();
        }
        if self.since < self.gap {
            // The last wake is old now: the next thing left goes at once.
            self.since = self.gap;
            return false;
        }
        self.ran && self.wake()
    }

    fn wake(&mut self) -> bool {
        self.since = 0;
        self.ran = false;
        self.left = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wakes() -> Wakes {
        Wakes::new(SampleRate::new(48_000.0).expect("a rate"))
    }

    #[test]
    fn a_block_that_left_something_wakes_at_once_when_nothing_was_sent_for_a_while() {
        let mut wakes = wakes();
        assert!(wakes.block(true, false, 64));
        assert_eq!(wakes.wait(), GAP);
        assert!(!wakes.quiet());
        assert_eq!(wakes.wait(), IDLE);
        assert!(wakes.block(true, false, 64));
    }

    /// Ten milliseconds at 48 kHz is 480 frames.
    #[test]
    fn blocks_that_left_something_wake_once_in_ten_milliseconds_of_audio() {
        let mut wakes = wakes();
        assert!(wakes.block(true, false, 48));
        let woken: Vec<_> = (1..=30).filter(|_| wakes.block(true, false, 48)).collect();
        assert_eq!(woken, [10, 20, 30]);
    }

    #[test]
    fn what_was_left_soon_after_a_wake_goes_when_the_blocks_stop() {
        let mut wakes = wakes();
        assert!(wakes.block(true, false, 64));
        assert!(!wakes.block(true, false, 64));
        assert!(!wakes.block(false, false, 64));
        assert_eq!(wakes.wait(), GAP);
        assert!(wakes.quiet());
        assert!(!wakes.quiet());
    }

    #[test]
    fn a_changed_gesture_and_a_flush_that_left_something_wake_at_once() {
        let mut wakes = wakes();
        assert!(wakes.block(true, false, 64));
        assert!(wakes.block(false, true, 64));
        assert!(wakes.block(true, false, 0));
    }

    /// A tenth of a second at 48 kHz is 4800 frames.
    #[test]
    fn blocks_that_left_nothing_wake_once_in_a_tenth_of_a_second_of_audio() {
        let mut wakes = wakes();
        let woken = (0..30).filter(|_| wakes.block(false, false, 480)).count();
        assert_eq!(woken, 3);
    }

    #[test]
    fn what_ran_before_a_quiet_wakes_once() {
        let mut wakes = wakes();
        assert!(!wakes.quiet());
        assert!(!wakes.block(false, false, 512));
        assert_eq!(wakes.wait(), EVERY);
        assert!(wakes.quiet());
        assert!(!wakes.quiet());
        assert_eq!(wakes.wait(), IDLE);
    }

    #[test]
    fn flushes_come_to_a_wake() {
        let mut wakes = wakes();
        assert_eq!(
            (0..4800).filter(|_| wakes.block(false, false, 0)).count(),
            1
        );
    }
}
