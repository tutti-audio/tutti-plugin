//! What the two sides of a plugin server, and the two threads of a CLAP plugin, say of gestures.
//!
//! A CLAP plugin's record of its gestures is on the audio thread, and each gesture of a parameter
//! has a number there. The main thread ends one by marking its number
//! ([`GestureEnds`](crate::gesture_ends::GestureEnds)), which the audio thread reads: it never
//! waits, and a gesture that begins after the marked one has another number.
//!
//! A server's client hears of gestures by two ways that keep no order between them, the answers to
//! blocks and the message that an editor closed. Both name the gesture by its number, and the
//! client keeps the newer of what it has and what it hears
//! ([`GestureState`](crate::gesture_ends::GestureState)).

#[cfg(loom)]
use loom::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicU64, Ordering};

/// No gesture of the place is marked.
const NONE: u64 = 0;

/// Every gesture of the place is ended, and all that come after.
const ALL: u64 = u64::MAX;

fn mark(number: u32) -> u64 {
    1 << 32 | u64::from(number)
}

/// The gestures the main thread ended, one place for each parameter of an activation.
#[derive(Debug)]
pub struct GestureEnds {
    marks: Box<[AtomicU64]>,
}

impl GestureEnds {
    /// With no gesture ended in any of `places`.
    pub fn new(places: usize) -> GestureEnds {
        GestureEnds {
            marks: (0..places).map(|_| AtomicU64::new(NONE)).collect(),
        }
    }

    /// Ends the gesture of `place` with this number. Main thread.
    pub fn end(&self, place: usize, number: u32) {
        self.marks[place].store(mark(number), Ordering::Release);
    }

    /// Ends every gesture of every place, those yet to begin among them. Main thread.
    pub fn end_all(&self) {
        for place in &self.marks {
            place.store(ALL, Ordering::Release);
        }
    }

    /// Whether the gesture of `place` with this number was ended.
    pub fn is_ended(&self, place: usize, number: u32) -> bool {
        let marked = self.marks[place].load(Ordering::Acquire);
        marked == ALL || marked == mark(number)
    }
}

/// Something has been heard of the parameter.
const HEARD: u64 = 1 << 63;
/// The gesture that was heard of has ended.
const ENDED: u64 = 1;

/// Whether a gesture is open on one parameter, as the side that hears of it has it.
///
/// A gesture that has a number is said with [`hear`](Self::hear), in any order: a later gesture
/// replaces an earlier one, and of one gesture the end stays. One that has none is said with
/// [`set`](Self::set), by one writer in order.
#[derive(Debug, Default)]
pub struct GestureState(AtomicU64);

impl GestureState {
    /// With no gesture open.
    pub fn new() -> GestureState {
        GestureState(AtomicU64::new(0))
    }

    /// Takes that the gesture with this number is open, or has ended. It is not taken when
    /// something newer has been heard.
    pub fn hear(&self, number: u32, is_open: bool) {
        let heard = HEARD | u64::from(number) << 1 | if is_open { 0 } else { ENDED };
        let mut before = self.0.load(Ordering::Acquire);
        while is_newer(heard, before) {
            match self
                .0
                .compare_exchange_weak(before, heard, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(now) => before = now,
            }
        }
    }

    /// Takes whether a gesture is open, from the one writer of an unnumbered parameter.
    pub fn set(&self, is_open: bool) {
        self.0
            .store(if is_open { HEARD } else { 0 }, Ordering::Release);
    }

    /// Whether a gesture is open.
    pub fn is_open(&self) -> bool {
        let state = self.0.load(Ordering::Acquire);
        state & HEARD != 0 && state & ENDED == 0
    }
}

/// Whether `heard` says more than `before`: of a later gesture, numbers wrapping, or the end of the
/// same one.
fn is_newer(heard: u64, before: u64) -> bool {
    if before & HEARD == 0 {
        return true;
    }
    let number = |state: u64| (state >> 1) as u32;
    let later = number(heard).wrapping_sub(number(before)) as i32;
    later > 0 || (later == 0 && heard & ENDED != 0 && before & ENDED == 0)
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn an_end_is_of_one_gesture() {
        let ends = GestureEnds::new(2);
        assert!(!ends.is_ended(0, 0));
        ends.end(0, 0);
        assert!(ends.is_ended(0, 0));
        assert!(!ends.is_ended(0, 1), "the next gesture of the place");
        assert!(!ends.is_ended(1, 0), "another place");
        ends.end_all();
        assert!(ends.is_ended(0, 1) && ends.is_ended(1, u32::MAX));
    }

    #[test]
    fn the_newer_of_what_was_heard_is_kept() {
        let state = GestureState::new();
        assert!(!state.is_open());
        state.hear(1, true);
        assert!(state.is_open());
        state.hear(1, false);
        assert!(!state.is_open());
        state.hear(1, true);
        assert!(!state.is_open(), "an answer from before the end");
        state.hear(2, true);
        assert!(state.is_open(), "the next gesture");
        state.hear(1, false);
        assert!(state.is_open(), "the end of the one before it");

        // The numbers wrap.
        let state = GestureState::new();
        state.hear(u32::MAX, false);
        state.hear(0, true);
        assert!(state.is_open());
        state.hear(u32::MAX, false);
        assert!(state.is_open());
    }

    #[test]
    fn an_unnumbered_gesture_is_what_was_last_set() {
        let state = GestureState::new();
        state.set(true);
        assert!(state.is_open());
        state.set(false);
        assert!(!state.is_open());
        state.set(true);
        assert!(state.is_open());
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc;
    use loom::thread;

    use super::*;

    /// The main thread marks a gesture while the audio thread sees it end and begins the next: the
    /// next is not ended, whichever comes first.
    #[test]
    fn a_mark_does_not_end_the_gesture_that_begins_after_it() {
        loom::model(|| {
            let ends = Arc::new(GestureEnds::new(1));
            let main = {
                let ends = Arc::clone(&ends);
                thread::spawn(move || ends.end(0, 1))
            };
            let _ = ends.is_ended(0, 1);
            assert!(!ends.is_ended(0, 2));
            main.join().expect("the main thread");
            assert!(ends.is_ended(0, 1) && !ends.is_ended(0, 2));
        });
    }

    /// The message that a gesture ended races the answers to blocks that say it open and then say
    /// the next one: the next one is open at the end.
    #[test]
    fn an_end_and_a_reopening_arrive_in_either_order() {
        loom::model(|| {
            let state = Arc::new(GestureState::new());
            let reader = {
                let state = Arc::clone(&state);
                thread::spawn(move || state.hear(1, false))
            };
            state.hear(1, true);
            state.hear(2, true);
            reader.join().expect("the reader");
            assert!(state.is_open());
        });
    }

    /// The same without a next one: the gesture has ended.
    #[test]
    fn an_end_stays_whatever_says_the_gesture_open() {
        loom::model(|| {
            let state = Arc::new(GestureState::new());
            let reader = {
                let state = Arc::clone(&state);
                thread::spawn(move || state.hear(1, false))
            };
            state.hear(1, true);
            reader.join().expect("the reader");
            assert!(!state.is_open());
        });
    }
}
