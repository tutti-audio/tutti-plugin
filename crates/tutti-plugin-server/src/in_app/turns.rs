//! Whose turn it is among the connections of a server that lives on an app's main thread, which
//! the app's run loop calls: also from inside a turn, when a plugin runs the loop in a call.
//!
//! - A turn takes at most one request of each connection, and ends once it has taken
//!   [`TURN_BUDGET`], so that the app's events are seen to between two turns however many
//!   connections have work.
//! - A call made while a plugin may be on the stack, from inside a turn or inside any callback of
//!   the loop's, is *nested*: it takes nothing that ends something, and does not reach the
//!   connection that is on the stack.
//! - Nothing is borrowed while a connection is visited: a visit may add a connection, and may drop
//!   the server.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

/// How long a turn goes on before it hands the thread back to the app: half a frame of a display.
/// The visit that crosses it is finished, however long it takes.
pub(super) const TURN_BUDGET: Duration = Duration::from_millis(8);

/// One connection, as the turns see it.
pub(super) trait Visit {
    /// Does one step of the connection's work. Nested, a plugin may be on the stack.
    fn visit(&mut self, is_nested: bool) -> Visited;

    /// How many plugins an audio thread may never give back.
    fn stuck(&mut self) -> usize;

    /// Ends a connection whose visit panicked, which is then forgotten with all it has; how many
    /// plugins that is.
    fn give_up(&mut self) -> usize;
}

/// What a visit left.
pub(super) struct Visited {
    /// Nothing is left of the connection: it is dropped.
    pub(super) is_gone: bool,
    /// More waits to be done.
    pub(super) has_more: bool,
    /// When it is next to be visited, woken or not.
    pub(super) due: Option<Instant>,
}

/// When the turns are to be run again, beside a wake.
pub(super) struct Next {
    /// At once: work is left.
    pub(super) is_due_now: bool,
    pub(super) due: Option<Instant>,
}

struct Slot<C> {
    number: u64,
    /// `None` while it is visited.
    connection: Option<C>,
    /// As of its last visit.
    stuck: usize,
}

pub(super) struct Turns<C> {
    slots: RefCell<Vec<Slot<C>>>,
    added: Cell<u64>,
    /// How many runs are on the stack.
    depth: Cell<usize>,
    /// The number of the connection the next run begins at.
    next_in_line: Cell<u64>,
    /// A nested run has left what only a run that is not can do.
    has_deferred: Cell<bool>,
    /// The plugins of the connections forgotten after a panic.
    forgotten: Cell<usize>,
}

impl<C: Visit> Turns<C> {
    pub(super) fn new() -> Turns<C> {
        Turns {
            slots: RefCell::new(Vec::new()),
            added: Cell::new(0),
            depth: Cell::new(0),
            next_in_line: Cell::new(0),
            has_deferred: Cell::new(false),
            forgotten: Cell::new(0),
        }
    }

    pub(super) fn add(&self, connection: C) {
        let number = self.added.get();
        self.added.set(number + 1);
        self.slots.borrow_mut().push(Slot {
            number,
            connection: Some(connection),
            stuck: 0,
        });
    }

    /// Visits the connections in turn, from the one after the last visited. `is_loop_nested` says
    /// that the run loop runs inside one of its own callbacks.
    pub(super) fn run(&self, is_loop_nested: bool) -> Next {
        let is_nested = is_loop_nested || self.depth.get() > 0;
        self.has_deferred.set(is_nested);
        self.depth.set(self.depth.get() + 1);
        let next = self.visit_each(is_nested);
        self.depth.set(self.depth.get() - 1);
        next
    }

    fn visit_each(&self, is_nested: bool) -> Next {
        let began = Instant::now();
        let mut next = Next {
            is_due_now: false,
            due: None,
        };
        let first = self.next_in_line.get();
        let mut numbers: Vec<u64> = self.slots.borrow().iter().map(|slot| slot.number).collect();
        // The slots are in the order of their numbers.
        let from = numbers.partition_point(|&number| number < first);
        numbers.rotate_left(from);
        for (visited, &number) in numbers.iter().enumerate() {
            if visited > 0 && began.elapsed() >= TURN_BUDGET {
                self.next_in_line.set(number);
                next.is_due_now = true;
                break;
            }
            let Some(mut connection) = self.take(number) else {
                continue;
            };
            let visit = catch_unwind(AssertUnwindSafe(|| {
                let visit = connection.visit(is_nested);
                let stuck = connection.stuck();
                (visit, stuck)
            }));
            let Ok((visit, stuck)) = visit else {
                // Dropping what a panic left halfway could run a plugin's code over it.
                self.forgotten
                    .set(self.forgotten.get() + connection.give_up());
                std::mem::forget(connection);
                self.slots.borrow_mut().retain(|slot| slot.number != number);
                continue;
            };
            next.is_due_now |= visit.has_more;
            next.due = next.due.into_iter().chain(visit.due).min();
            if visit.is_gone {
                self.slots.borrow_mut().retain(|slot| slot.number != number);
                // Outside the borrow: a drop may run a plugin's code.
                drop(connection);
            } else if let Some(slot) = self
                .slots
                .borrow_mut()
                .iter_mut()
                .find(|slot| slot.number == number)
            {
                slot.connection = Some(connection);
                slot.stuck = stuck;
            }
        }
        next
    }

    /// Takes the connection numbered `number` out of its slot, unless it is on the stack.
    fn take(&self, number: u64) -> Option<C> {
        let mut slots = self.slots.borrow_mut();
        let slot = slots.iter_mut().find(|slot| slot.number == number)?;
        slot.connection.take()
    }

    /// Whether a nested run has left something for a run that is not.
    pub(super) fn has_deferred(&self) -> bool {
        self.has_deferred.get()
    }

    /// Whether some connection is not yet gone and has no stuck plugin to keep it for good.
    pub(super) fn has_live_connection(&self) -> bool {
        self.slots.borrow().iter().any(|slot| slot.stuck == 0)
    }

    /// How many plugins are stuck or forgotten.
    pub(super) fn leaked(&self) -> usize {
        let stuck: usize = self.slots.borrow().iter().map(|slot| slot.stuck).sum();
        stuck + self.forgotten.get()
    }
}

#[cfg(test)]
mod tests;
