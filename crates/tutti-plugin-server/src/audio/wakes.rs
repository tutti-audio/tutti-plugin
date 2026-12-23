//! When the audio thread wakes the main thread after blocks.
//!
//! A block that left something for the controller wakes it at once, and what a plugin raises itself runs its own wake.
//! A plugin also changes things without saying so, which only a take on the main thread reads: a VST 3 tail, and the
//! controller's counts of calls the plugin made wrongly. For those the main thread is woken once in [`EVERY`] of audio
//! while blocks run, and once when [`EVERY`] has passed without one.

use std::time::Duration;

use tutti_units::SampleRate;

/// The longest what a plugin changes without saying so waits, in audio while blocks run and in time once they stop.
const EVERY: Duration = Duration::from_millis(100);

/// How long a wait for a request is when no block has run since the last wake. Nothing runs out: the client's end of
/// the exchange going away is what ends the thread.
const IDLE: Duration = Duration::from_secs(3600);

/// What the audio thread has run since it last woke the main thread. It allocates nothing and reads no clock.
pub(super) struct Wakes {
    /// [`EVERY`] in frames.
    every: usize,
    /// The frames of the blocks since the last wake; `None` when there was no block.
    since: Option<usize>,
}

impl Wakes {
    pub(super) fn new(rate: SampleRate) -> Wakes {
        Wakes {
            every: (rate.get() * EVERY.as_secs_f64()) as usize,
            since: None,
        }
    }

    /// A request of `frames` frames has run, which `left` something for the controller. Whether to wake the main
    /// thread now.
    pub(super) fn block(&mut self, left: bool, frames: usize) -> bool {
        // A flush has no frames and counts as one, so that a run of them comes to a wake too.
        let since = self.since.unwrap_or(0).saturating_add(frames.max(1));
        let wake = left || since >= self.every;
        self.since = (!wake).then_some(since);
        wake
    }

    /// How long to wait for the next request.
    pub(super) fn wait(&self) -> Duration {
        match self.since {
            Some(_) => EVERY,
            None => IDLE,
        }
    }

    /// No request came in [`wait`](Self::wait). Whether to wake the main thread.
    pub(super) fn quiet(&mut self) -> bool {
        self.since.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wakes() -> Wakes {
        Wakes::new(SampleRate::new(48_000.0).expect("a rate"))
    }

    #[test]
    fn a_block_that_left_something_wakes_at_once() {
        let mut wakes = wakes();
        assert!(wakes.block(true, 64));
        assert!(!wakes.quiet());
        assert_eq!(wakes.wait(), IDLE);
    }

    /// A tenth of a second at 48 kHz is 4800 frames.
    #[test]
    fn blocks_that_left_nothing_wake_once_in_a_tenth_of_a_second_of_audio() {
        let mut wakes = wakes();
        let woken = (0..30).filter(|_| wakes.block(false, 480)).count();
        assert_eq!(woken, 3);
    }

    #[test]
    fn what_ran_before_a_quiet_wakes_once() {
        let mut wakes = wakes();
        assert!(!wakes.quiet());
        assert!(!wakes.block(false, 512));
        assert_eq!(wakes.wait(), EVERY);
        assert!(wakes.quiet());
        assert!(!wakes.quiet());
    }

    #[test]
    fn flushes_come_to_a_wake() {
        let mut wakes = wakes();
        assert_eq!((0..4800).filter(|_| wakes.block(false, 0)).count(), 1);
    }
}
