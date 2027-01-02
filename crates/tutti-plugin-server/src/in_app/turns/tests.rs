use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::thread;

use super::*;

/// What a connection does when it is visited.
type Behave = Box<dyn FnMut(bool) -> bool>;

struct Fake {
    /// Its drop panics.
    panics_dropped: bool,
    name: &'static str,
    log: Rc<RefCell<Vec<(&'static str, bool)>>>,
    behave: Behave,
    dropped: Rc<Cell<bool>>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.dropped.set(true);
        assert!(!self.panics_dropped, "a plugin's, dropped");
    }
}

impl Visit for Fake {
    fn visit(&mut self, is_nested: bool) -> Visited {
        self.log.borrow_mut().push((self.name, is_nested));
        let is_gone = (self.behave)(is_nested);
        Visited {
            is_gone,
            has_more: false,
            due: None,
            leaked: 0,
            is_only_leaked: false,
        }
    }

    fn give_up(&mut self) -> usize {
        1
    }
}

#[derive(Default)]
struct Trial {
    log: Rc<RefCell<Vec<(&'static str, bool)>>>,
}

impl Trial {
    fn add(
        &self,
        turns: &Turns<Fake>,
        name: &'static str,
        behave: impl FnMut(bool) -> bool + 'static,
    ) -> Rc<Cell<bool>> {
        let dropped = Rc::new(Cell::new(false));
        turns.add(Fake {
            panics_dropped: name == "panics when dropped",
            name,
            log: Rc::clone(&self.log),
            behave: Box::new(behave),
            dropped: Rc::clone(&dropped),
        });
        dropped
    }

    fn visits(&self) -> Vec<(&'static str, bool)> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
}

#[test]
fn a_run_from_inside_a_visit_reaches_the_others_alone_and_says_they_are_nested() {
    let turns = Rc::new(Turns::new());
    let trial = Trial::default();
    trial.add(&turns, "a", |_| false);
    // "b" runs the loop from its call, as a plugin with a dialog does.
    let inner = Rc::clone(&turns);
    trial.add(&turns, "b", move |is_nested| {
        if !is_nested {
            inner.run(false);
        }
        false
    });
    trial.add(&turns, "c", |_| false);
    let next = turns.run(false);
    // "a" was visited before the nested run saw what is left for it.
    assert!(next.is_due_now);
    assert_eq!(
        trial.visits(),
        [
            ("a", false),
            ("b", false),
            ("a", true),
            ("c", true),
            ("c", false)
        ]
    );
    assert!(turns.has_deferred());
    turns.run(false);
    assert!(trial.visits().iter().take(2).all(|&(_, nested)| !nested));
}

#[test]
fn a_run_from_a_loop_that_is_nested_is_nested() {
    let turns = Turns::new();
    let trial = Trial::default();
    trial.add(&turns, "a", |_| false);
    turns.run(true);
    assert_eq!(trial.visits(), [("a", true)]);
    assert!(turns.has_deferred());
    turns.run(false);
    assert_eq!(trial.visits(), [("a", false)]);
    assert!(!turns.has_deferred());
}

#[test]
fn a_connection_on_the_stack_is_not_freed_from_inside_its_visit() {
    let turns = Rc::new(Turns::new());
    let trial = Trial::default();
    let inner = Rc::clone(&turns);
    let is_dropped = Rc::new(Cell::new(false));
    let seen = Rc::clone(&is_dropped);
    let dropped = trial.add(&turns, "a", move |is_nested| {
        if !is_nested {
            inner.run(false);
            assert!(!seen.get(), "dropped while it ran");
        }
        true
    });
    turns.run(false);
    assert!(dropped.get(), "gone once its visit is over");
}

#[test]
fn a_run_ends_past_its_budget_and_the_next_goes_on_where_it_stopped() {
    let turns = Turns::new();
    let trial = Trial::default();
    for name in ["a", "b", "c"] {
        trial.add(&turns, name, |_| {
            thread::sleep(TURN_BUDGET + Duration::from_millis(1));
            false
        });
    }
    for name in ["a", "b", "c", "a"] {
        assert!(turns.run(false).is_due_now);
        assert_eq!(trial.visits(), [(name, false)]);
    }
}

#[test]
fn a_panic_forgets_that_connection_and_no_other() {
    let turns = Turns::new();
    let trial = Trial::default();
    let dropped = trial.add(&turns, "a", |_| panic!("a plugin's"));
    trial.add(&turns, "b", |_| false);
    turns.run(false);
    let mut visits = trial.visits();
    // Printing the panic can take longer than a turn's budget: "b" is then the next run's.
    if visits.len() < 2 {
        turns.run(false);
        visits.extend(trial.visits());
    }
    assert_eq!(visits, [("a", false), ("b", false)]);
    assert_eq!(turns.leaked(), 1);
    assert!(!dropped.get());
    turns.run(false);
    assert_eq!(trial.visits(), [("b", false)]);
}

#[test]
fn a_panic_in_a_drop_leaves_no_run_on_the_stack() {
    let turns = Turns::new();
    let trial = Trial::default();
    trial.add(&turns, "panics when dropped", |_| true);
    assert!(catch_unwind(AssertUnwindSafe(|| turns.run(false))).is_err());
    trial.visits();
    trial.add(&turns, "a", |_| false);
    turns.run(false);
    assert_eq!(trial.visits(), [("a", false)]);
}
