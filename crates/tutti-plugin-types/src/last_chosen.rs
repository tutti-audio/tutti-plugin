//! Which entry of a list that only grows was chosen last.

#[cfg(loom)]
use loom::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicUsize, Ordering};

/// The place, in a list that only grows, of the entry chosen last, for threads that follow the
/// choice without waiting. It is 0 until the first choice.
#[derive(Debug)]
pub struct LastChosen(AtomicUsize);

impl LastChosen {
    /// The entry at place 0.
    #[allow(
        clippy::new_without_default,
        reason = "loom's atomic has no const constructor"
    )]
    pub fn new() -> LastChosen {
        LastChosen(AtomicUsize::new(0))
    }

    /// Chooses the entry at `place`, which was added to its list before this call.
    pub fn choose(&self, place: usize) {
        self.0.store(place, Ordering::Release);
    }

    /// The place chosen last: what its list held when it was chosen is there to be read.
    pub fn chosen(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc;
    use loom::sync::atomic::{AtomicUsize, Ordering};
    use loom::thread;

    use super::LastChosen;

    /// A thread that follows a choice finds the entry that was added before it.
    #[test]
    fn a_chosen_entry_is_there() {
        loom::model(|| {
            let entry = Arc::new(AtomicUsize::new(0));
            let last = Arc::new(LastChosen::new());
            let follower = {
                let (entry, last) = (Arc::clone(&entry), Arc::clone(&last));
                thread::spawn(move || {
                    if last.chosen() == 1 {
                        assert_eq!(entry.load(Ordering::Relaxed), 7);
                    }
                })
            };
            entry.store(7, Ordering::Relaxed);
            last.choose(1);
            follower.join().expect("follows");
        });
    }
}
