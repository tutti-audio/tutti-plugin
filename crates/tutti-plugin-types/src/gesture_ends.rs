//! How the main thread ends the gestures of a CLAP plugin, whose record of them is on the audio
//! thread.
//!
//! The main thread marks each gesture it ends, by its parameter's place and its number among that
//! parameter's, and then publishes. The audio thread never waits: it reads the marks of the
//! gestures it asks about, and looks for [`changed`](crate::gesture_ends::GestureEnds::changed) once in a block.

#[cfg(loom)]
use loom::sync::atomic::{AtomicU32, AtomicU64, Ordering};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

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
    published: AtomicU32,
}

impl GestureEnds {
    /// With no gesture ended in any of `places`.
    pub fn new(places: usize) -> GestureEnds {
        GestureEnds {
            marks: (0..places).map(|_| AtomicU64::new(NONE)).collect(),
            published: AtomicU32::new(0),
        }
    }

    /// Ends the gesture of `place` with this number. Main thread; [`publish`](Self::publish) after
    /// the last of them.
    pub fn end(&self, place: usize, number: u32) {
        self.marks[place].store(mark(number), Ordering::Release);
    }

    /// Ends every gesture of every place, those yet to begin among them. Main thread.
    pub fn end_all(&self) {
        for place in &self.marks {
            place.store(ALL, Ordering::Release);
        }
        self.publish();
    }

    /// Makes the ends so far seen by [`changed`](Self::changed). Main thread.
    pub fn publish(&self) {
        self.published.fetch_add(1, Ordering::Release);
    }

    /// Whether the gesture of `place` with this number was ended.
    pub fn is_ended(&self, place: usize, number: u32) -> bool {
        let marked = self.marks[place].load(Ordering::Acquire);
        marked == ALL || marked == mark(number)
    }

    /// Whether ends were published since the call that left `seen`. If so, every end published is
    /// seen by [`is_ended`](Self::is_ended) on this thread.
    pub fn changed(&self, seen: &mut u32) -> bool {
        let published = self.published.load(Ordering::Acquire);
        std::mem::replace(seen, published) != published
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn an_end_is_of_one_gesture() {
        let ends = GestureEnds::new(2);
        let mut seen = 0;
        assert!(!ends.is_ended(0, 0));
        assert!(!ends.changed(&mut seen));
        ends.end(0, 0);
        ends.publish();
        assert!(ends.changed(&mut seen));
        assert!(!ends.changed(&mut seen));
        assert!(ends.is_ended(0, 0));
        assert!(!ends.is_ended(0, 1), "the next gesture of the place");
        assert!(!ends.is_ended(1, 0), "another place");
        ends.end_all();
        assert!(ends.changed(&mut seen));
        assert!(ends.is_ended(0, 1) && ends.is_ended(1, u32::MAX));
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc;
    use loom::thread;

    use super::*;

    /// An audio thread that saw the ends published sees each of them: one that missed a mark would
    /// report its gesture open, and not look again.
    #[test]
    fn a_published_end_is_seen() {
        loom::model(|| {
            let ends = Arc::new(GestureEnds::new(2));
            let main = {
                let ends = Arc::clone(&ends);
                thread::spawn(move || {
                    ends.end(0, 3);
                    ends.end(1, 5);
                    ends.publish();
                })
            };
            let mut seen = 0;
            if ends.changed(&mut seen) {
                assert!(ends.is_ended(0, 3) && ends.is_ended(1, 5));
            }
            main.join().expect("the main thread");
            assert!(seen == 1 || ends.changed(&mut seen));
        });
    }
}
