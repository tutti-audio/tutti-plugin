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
    /// How many plugins of an ended connection an audio thread may never give back. A connection
    /// that has not ended has none.
    pub(super) leaked: usize,
    /// The connection has ended, and those are all that is left of it.
    pub(super) is_only_leaked: bool,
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
    /// As of its last visit that was not nested.
    leaked: usize,
    is_only_leaked: bool,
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
            leaked: 0,
            is_only_leaked: false,
        });
    }

    /// Visits the connections in turn, from the one after the last visited. `is_loop_nested` says
    /// that the run loop runs inside one of its own callbacks.
    pub(super) fn run(&self, is_loop_nested: bool) -> Next {
        let is_nested = is_loop_nested || self.depth.get() > 0;
        self.has_deferred.set(is_nested);
        let on_stack = OnStack::enter(&self.depth);
        let mut next = self.visit_each(is_nested);
        drop(on_stack);
        // A nested run has left something behind, perhaps for a connection this one had visited
        // already, and nothing else may ever wake the thread for it.
        next.is_due_now |= !is_nested && self.has_deferred.get();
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
            let Ok(visit) = catch_unwind(AssertUnwindSafe(|| connection.visit(is_nested))) else {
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
                // A nested visit looks at nothing that ends.
                if !is_nested {
                    slot.leaked = visit.leaked;
                    slot.is_only_leaked = visit.is_only_leaked;
                }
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

    /// The turns and each connection, in words.
    #[cfg(target_os = "macos")]
    pub(super) fn describe(&self, connection: impl Fn(&mut C) -> String) -> String {
        // A panic may be what asks, with anything borrowed.
        let Ok(mut slots) = self.slots.try_borrow_mut() else {
            return "turns: in use".to_owned();
        };
        let slots: Vec<String> = slots
            .iter_mut()
            .map(|slot| {
                let what = match &mut slot.connection {
                    Some(there) => connection(there),
                    None => "being visited".to_owned(),
                };
                format!("connection {}: {what}", slot.number)
            })
            .collect();
        format!(
            "turns: {} on the stack, next in line {}, deferred by a nested run: {}\n  {}",
            self.depth.get(),
            self.next_in_line.get(),
            self.has_deferred.get(),
            slots.join("\n  "),
        )
    }

    /// Whether a nested run has left something for a run that is not.
    pub(super) fn has_deferred(&self) -> bool {
        self.has_deferred.get()
    }

    /// Whether some connection is still there with more than what is leaked for good: one that
    /// serves, or one that is still ending.
    pub(super) fn has_unended_connection(&self) -> bool {
        self.slots.borrow().iter().any(|slot| !slot.is_only_leaked)
    }

    /// How many plugins are leaked for good: hung or panicked ones of ended connections, and
    /// those of the connections forgotten.
    pub(super) fn leaked(&self) -> usize {
        let leaked: usize = self.slots.borrow().iter().map(|slot| slot.leaked).sum();
        leaked + self.forgotten.get()
    }
}

/// One more run on the stack while this lives, also when what it calls panics.
struct OnStack<'a>(&'a Cell<usize>);

impl OnStack<'_> {
    fn enter(depth: &Cell<usize>) -> OnStack<'_> {
        depth.set(depth.get() + 1);
        OnStack(depth)
    }
}

impl Drop for OnStack<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

#[cfg(test)]
mod tests;
