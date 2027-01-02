//! Which entry of a list that only grows was chosen last.

#[cfg(loom)]
use loom::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicU64, Ordering};

/// One choice of a [`LastChosen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    /// Which choice it was, counted from 1; 0 before the first. The same entry chosen again is
    /// another choice.
    pub number: u32,
    /// The place of the entry chosen, 0 before the first.
    pub place: u32,
}

/// The place, in a list that only grows, of the entry chosen last, for threads that follow the
/// choices of one thread without waiting.
#[derive(Debug)]
pub struct LastChosen(AtomicU64);

impl LastChosen {
    /// No choice yet.
    #[allow(
        clippy::new_without_default,
        reason = "loom's atomic has no const constructor"
    )]
    pub fn new() -> LastChosen {
        LastChosen(AtomicU64::new(0))
    }

    /// Chooses the entry at `place`, which was added to its list before this call. One thread
    /// alone chooses.
    pub fn choose(&self, place: u32) {
        let number = (self.0.load(Ordering::Relaxed) >> 32) as u32;
        let choice = u64::from(number.wrapping_add(1)) << 32 | u64::from(place);
        self.0.store(choice, Ordering::Release);
    }

    /// The last choice: what its list held when it was made is there to be read.
    pub fn chosen(&self) -> Choice {
        let choice = self.0.load(Ordering::Acquire);
        Choice {
            number: (choice >> 32) as u32,
            place: choice as u32,
        }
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
                    if last.chosen().place == 1 {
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
