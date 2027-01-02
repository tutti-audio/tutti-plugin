//! Which of the acts on a parameter the plugin's value comes from: what the host, a plugin server
//! and the client of one share to agree on what is newest.
//!
//! Every act that gives a parameter a value has a number, its turn, drawn from one counter: a
//! value set, a change pushed, a state loaded, an edit in the plugin's window. The table keeps,
//! per parameter, the turn of the act the plugin's value comes from. A value is given to the
//! plugin only if its turn is not older than that, and it is still to be given while it is newer.
//!
//! The table lies wherever its `Cells` do: on the heap for a plugin in the app's process, in
//! shared memory between a client and a plugin server.

use std::fmt;
use std::sync::Arc;

use tutti_rt_seqlock::{SeqLockReader, SeqLockWriter};

#[cfg(loom)]
use loom::sync::atomic::{AtomicU64, Ordering, fence};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicU64, Ordering, fence};

/// The atomic a cell of the table is.
pub type Cell = AtomicU64;

/// The space between two turns. An act draws the first of its step; the three after it are for
/// what has no turn of its own:
///
/// | turn | whose |
/// |---|---|
/// | +0 | a turn drawn: a set, a push, a restore or preset load, and what the plugin says between calls |
/// | +1 | nothing's own: what an edit made while a state loaded replaces before the plugin has it |
/// | +2 | the values set on top of a loaded state, and what the plugin says while it loads |
/// | +3 | what the plugin says during another call into it |
///
/// An edit of the turn `t` marks `t - 1` until the plugin has it, which is the row above it. No
/// row is free: a fifth kind of thing does not fit, and needs a longer step.
pub const STEP: u64 = 4;

/// The turn of the values set on top of the state loaded as the act of `load`, and of what the
/// plugin says while it loads it: after the load, before anything said during a later call.
#[must_use]
pub fn in_load(load: u64) -> u64 {
    load.saturating_add(2)
}

/// The turn of what a plugin says during a call, the newest thing it can know of being the act of
/// `newest`: the last of that step, after what a load there gives and before the next act.
#[must_use]
pub fn in_call(newest: u64) -> u64 {
    (newest - newest % STEP).saturating_add(STEP - 1)
}

/// Where a table lies: the counter's cell first, then one cell per parameter.
pub trait Cells: Send + Sync {
    /// How many cells there are.
    fn count(&self) -> usize;

    /// The cell at `index`, which is below [`count`](Self::count).
    fn cell(&self, index: usize) -> &Cell;
}

impl Cells for Box<[Cell]> {
    fn count(&self) -> usize {
        self.len()
    }

    fn cell(&self, index: usize) -> &Cell {
        &self[index]
    }
}

/// The table. A clone is another handle of the same one.
#[derive(Clone)]
pub struct TurnTable {
    cells: Arc<dyn Cells>,
}

impl fmt::Debug for TurnTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnTable")
            .field("parameters", &self.len())
            .finish_non_exhaustive()
    }
}

impl TurnTable {
    /// A table of `parameters` on the heap.
    #[must_use]
    pub fn new(parameters: usize) -> TurnTable {
        let cells: Box<[Cell]> = (0..=parameters).map(|_| Cell::new(0)).collect();
        TurnTable {
            cells: Arc::new(cells),
        }
    }

    /// The table in `cells`, as whoever made it left it.
    #[must_use]
    pub fn over(cells: Arc<dyn Cells>) -> TurnTable {
        TurnTable { cells }
    }

    /// How many parameters the table has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cells.count().saturating_sub(1)
    }

    /// Whether it has none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The turn of a new act.
    ///
    /// Relaxed is enough: the counter alone orders two turns drawn one after the other, and what
    /// a turn belongs to travels by a message or a slot, which order it.
    #[must_use]
    pub fn draw(&self) -> u64 {
        match self.cells.count() {
            0 => 0,
            _ => self
                .cells
                .cell(0)
                .fetch_add(STEP, Ordering::Relaxed)
                .wrapping_add(STEP),
        }
    }

    /// Draws after every turn drawn from `before` so far. For a table that takes the place of
    /// `before` while values with its turns are still to reach the plugin: a turn of this one's
    /// that is lower would count as older than them.
    pub fn draw_after(&self, before: &TurnTable) {
        if self.cells.count() > 0 && before.cells.count() > 0 {
            // Relaxed, as the draws are: nobody draws from this table yet. A server's client has
            // its memory, and makes no use of it before the answer to the activation.
            let drawn = before.cells.cell(0).load(Ordering::Relaxed);
            self.cells.cell(0).fetch_max(drawn, Ordering::Relaxed);
        }
    }

    /// The turn of the act the value of the parameter in `slot` comes from. 0 for a slot the table
    /// does not have.
    ///
    /// Acquire: whoever sees a turn here also sees what was written before it was put here, such
    /// as what the plugin did with the value.
    #[must_use]
    pub fn turn_of(&self, slot: usize) -> u64 {
        self.slot(slot)
            .map_or(0, |cell| cell.load(Ordering::Acquire))
    }

    /// Whether a value of `turn` is still to be given to the plugin: newer than what it has.
    #[must_use]
    pub fn is_newer(&self, slot: usize, turn: u64) -> bool {
        turn > self.turn_of(slot)
    }

    /// The plugin's value now comes from the act of `turn`, unless it comes from a newer one.
    ///
    /// Release, for the readers' Acquire.
    pub fn advance(&self, slot: usize, turn: u64) {
        if let Some(cell) = self.slot(slot) {
            cell.fetch_max(turn, Ordering::Release);
        }
    }

    /// [`advance`](Self::advance) for every parameter.
    pub fn advance_all(&self, turn: u64) {
        for slot in 0..self.len() {
            self.advance(slot, turn);
        }
    }

    /// A loaded state gave every parameter its value, at `turn`: also those that had a newer one.
    ///
    /// Only while no block runs ([`Blocks::wait_for_running`]): a block could otherwise advance
    /// a parameter after this and take back what the state replaced.
    pub fn replace_all(&self, turn: u64) {
        for slot in 0..self.len() {
            if let Some(cell) = self.slot(slot) {
                cell.store(turn, Ordering::Release);
            }
        }
    }

    fn slot(&self, slot: usize) -> Option<&Cell> {
        (slot < self.len()).then(|| self.cells.cell(slot + 1))
    }
}

/// The writing end of the last value pushed to a block for one parameter, with the block's turn:
/// the audio thread's. It neither locks nor waits.
#[derive(Debug)]
pub struct PushedWriter(SeqLockWriter<[u64; 2]>);

/// The reading end of a [`PushedWriter`], for any thread.
pub struct PushedReader(SeqLockReader<[u64; 2]>);

impl fmt::Debug for PushedReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushedReader").finish_non_exhaustive()
    }
}

/// The two ends for one parameter. Nothing is pushed yet.
#[must_use]
pub fn pushed() -> (PushedWriter, PushedReader) {
    let writer = SeqLockWriter::new();
    let reader = writer.reader();
    (PushedWriter(writer), PushedReader(reader))
}

impl PushedWriter {
    /// The block of `turn`, which is above 0, carries a pushed change to the value of `bits`.
    pub fn push(&mut self, bits: u64, turn: u64) {
        self.0.write([bits, turn]);
    }

    /// The block of `turn` did not run: what it carried is nowhere.
    pub fn take_back(&mut self, turn: u64) {
        if self.0.last().is_some_and(|[_, last]| last == turn) {
            self.0.write([0, 0]);
        }
    }
}

impl PushedReader {
    /// The bits of the value and the turn of one push, never of two: the sequence lock gives a
    /// whole write or nothing. `None` where nothing is pushed, and where every look overlapped a
    /// write.
    #[must_use]
    pub fn read(&self) -> Option<(u64, u64)> {
        match self.0.read()? {
            [_, 0] => None,
            [bits, turn] => Some((bits, turn)),
        }
    }
}

/// Counts the blocks and flushes of one processor, so that a load can wait for the one that runs.
/// The count is odd while one does.
#[derive(Debug, Default)]
pub struct Blocks {
    count: AtomicU64,
    /// The turn of the newest load asked of the plugin, or 0.
    load: AtomicU64,
}

/// A block or flush that runs. Dropping it ends it, in a panic too.
#[derive(Debug)]
pub struct RunningBlock<'a>(&'a Blocks);

impl Blocks {
    /// A block or flush begins. Its thread then looks whether a load has asked to be alone.
    #[must_use]
    pub fn enter(&self) -> RunningBlock<'_> {
        self.count.fetch_add(1, Ordering::Relaxed);
        // Pairs with the fence of `wait_for_running`: either that load sees this block, or this
        // block sees what the loading thread wrote before its fence.
        fence(Ordering::SeqCst);
        RunningBlock(self)
    }

    /// Waits until the block that runs now, if one does, has ended. `wait` is called between two
    /// looks; `false` from it gives up, and so does this.
    ///
    /// The caller has first written what makes a block that begins from here on leave values
    /// alone.
    pub fn wait_for_running(&self, mut wait: impl FnMut() -> bool) -> bool {
        fence(Ordering::SeqCst);
        // Acquire, to see all that the block that ended did.
        let seen = self.count.load(Ordering::Acquire);
        if seen.is_multiple_of(2) {
            return true;
        }
        while self.count.load(Ordering::Acquire) == seen {
            if !wait() {
                return false;
            }
        }
        true
    }
}

impl Blocks {
    /// A load of the act of `turn` begins: it replaces what was pushed before it, so a block that
    /// enters from here on leaves that out ([`is_replaced`](Self::is_replaced)). Returns what
    /// [`fail_load`](Self::fail_load) is given if it fails. Call it before
    /// [`wait_for_running`](Self::wait_for_running).
    pub fn begin_load(&self, turn: u64) -> u64 {
        // Relaxed: the fences of `wait_for_running` and `enter` order it.
        self.load.swap(turn, Ordering::Relaxed)
    }

    /// The load failed, and what was pushed before it stands again, save what a block that
    /// entered during the load has left out: that is gone. `before` is what its
    /// [`begin_load`](Self::begin_load) returned.
    pub fn fail_load(&self, before: u64) {
        self.load.store(before, Ordering::Relaxed);
    }

    /// Whether a value pushed as the act of `turn` is from before the newest load, which
    /// replaces it. A block that has [entered](Self::enter) asks.
    #[must_use]
    pub fn is_replaced(&self, turn: u64) -> bool {
        turn < self.load.load(Ordering::Relaxed)
    }

    /// The block or flush that runs now, to ask [`has_ended`](Self::has_ended) of later.
    #[must_use]
    pub fn running(&self) -> Option<u64> {
        let count = self.count.load(Ordering::Acquire);
        (!count.is_multiple_of(2)).then_some(count)
    }

    /// Whether `block`, which [`running`](Self::running) gave, has ended, whether or not another
    /// runs by now. All it did is then to be seen.
    #[must_use]
    pub fn has_ended(&self, block: u64) -> bool {
        fence(Ordering::SeqCst);
        // Acquire, to see all that the block did.
        self.count.load(Ordering::Acquire) != block
    }
}

impl Drop for RunningBlock<'_> {
    fn drop(&mut self) {
        // Release, for the waiting load's Acquire.
        self.0.count.fetch_add(1, Ordering::Release);
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_to_be_given_while_it_is_newer() {
        let table = TurnTable::new(2);
        let first = table.draw();
        let second = table.draw();
        assert!(second >= first + STEP);
        assert!(table.is_newer(0, first));
        table.advance(0, second);
        assert!(!table.is_newer(0, first));
        assert!(!table.is_newer(0, second));
        assert!(table.is_newer(1, first));
        table.advance(0, first);
        assert_eq!(table.turn_of(0), second);
        table.replace_all(first);
        assert_eq!(table.turn_of(0), first);
    }

    #[test]
    fn a_push_is_read_until_its_own_block_is_taken_back() {
        let (mut writer, reader) = pushed();
        assert_eq!(reader.read(), None);
        writer.push(1, 4);
        writer.take_back(8);
        assert_eq!(reader.read(), Some((1, 4)));
        writer.take_back(4);
        assert_eq!(reader.read(), None);
    }

    /// The four places of a step, in their order.
    #[test]
    fn a_load_then_a_call_then_the_next_act() {
        let table = TurnTable::new(1);
        let act = table.draw();
        let next = table.draw();
        assert!(act < in_load(act) - 1);
        assert!(in_load(act) < in_call(act));
        assert!(in_load(act) < in_call(in_load(act)));
        assert!(in_call(act) < next);
        // What is said after something said in a call stays in its step.
        assert_eq!(in_call(in_call(act)), in_call(act));
    }

    #[test]
    fn a_slot_the_table_does_not_have_is_left_alone() {
        let table = TurnTable::new(1);
        table.advance(1, 8);
        assert_eq!(table.turn_of(1), 0);
        assert_eq!(TurnTable::new(0).len(), 0);
    }

    #[test]
    fn a_load_replaces_what_was_pushed_before_it_until_it_fails() {
        let blocks = Blocks::default();
        assert!(!blocks.is_replaced(4));
        let before = blocks.begin_load(8);
        assert!(blocks.is_replaced(4));
        assert!(!blocks.is_replaced(12));
        blocks.fail_load(before);
        assert!(!blocks.is_replaced(4));
    }

    #[test]
    fn a_wait_gives_up_on_a_block_that_does_not_end() {
        let blocks = Blocks::default();
        assert!(blocks.wait_for_running(|| false));
        let running = blocks.enter();
        assert!(!blocks.wait_for_running(|| false));
        drop(running);
        assert!(blocks.wait_for_running(|| false));
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc as LoomArc;
    use loom::sync::atomic::AtomicBool;
    use loom::thread;

    use super::*;

    /// A block that gives the plugin a value against a load: the load's turn is what stays, also
    /// when the block's value was newer than the load.
    #[test]
    fn a_load_stands_over_the_block_it_waited_for() {
        for given in [4, 12] {
            loom::model(move || {
                let table = TurnTable::new(1);
                let blocks = LoomArc::new(Blocks::default());
                let loading = LoomArc::new(AtomicBool::new(false));
                let audio = {
                    let (table, blocks, loading) = (table.clone(), blocks.clone(), loading.clone());
                    thread::spawn(move || {
                        let _running = blocks.enter();
                        if !loading.load(Ordering::Acquire) {
                            table.advance(0, given);
                        }
                    })
                };
                loading.store(true, Ordering::Release);
                blocks.wait_for_running(|| {
                    thread::yield_now();
                    true
                });
                table.replace_all(8);
                loading.store(false, Ordering::Release);
                audio.join().expect("the block");
                // A block that began after the load was over advances again, as it may.
                let turn = table.turn_of(0);
                assert!(turn == 8 || (given > 8 && turn == given), "{turn}");
            });
        }
    }

    /// A load that does not wait for a block is seen by it: what was pushed before the load is
    /// not given over what is loaded.
    #[test]
    fn a_block_a_load_does_not_wait_for_sees_the_load() {
        loom::model(|| {
            let blocks = LoomArc::new(Blocks::default());
            let table = TurnTable::new(1);
            let audio = {
                let (blocks, table) = (blocks.clone(), table.clone());
                thread::spawn(move || {
                    let _running = blocks.enter();
                    if !blocks.is_replaced(4) {
                        table.advance(0, 4);
                    }
                })
            };
            blocks.begin_load(8);
            blocks.wait_for_running(|| {
                thread::yield_now();
                true
            });
            table.replace_all(8);
            audio.join().expect("the block");
            assert_eq!(table.turn_of(0), 8);
        });
    }

    /// The block thread and the main thread advance one parameter: the newer turn stays.
    #[test]
    fn the_newer_of_two_advances_stays() {
        loom::model(|| {
            let table = TurnTable::new(1);
            let other = {
                let table = table.clone();
                thread::spawn(move || table.advance(0, 8))
            };
            table.advance(0, 4);
            other.join().expect("the other");
            assert_eq!(table.turn_of(0), 8);
        });
    }

    /// A pushed value is read whole, with its own turn, or not at all, also while it is taken back.
    #[test]
    fn a_pushed_value_is_read_with_its_own_turn() {
        loom::model(|| {
            let (mut writer, reader) = pushed();
            let audio = thread::spawn(move || {
                writer.push(1, 4);
                writer.push(2, 8);
                writer.take_back(8);
            });
            let read = reader.read();
            assert!(matches!(read, None | Some((1, 4) | (2, 8))), "{read:?}");
            audio.join().expect("the blocks");
            assert_eq!(reader.read(), None);
        });
    }

    #[test]
    fn a_turn_is_seen_after_what_it_stands_for() {
        loom::model(|| {
            let table = TurnTable::new(1);
            let plugin = LoomArc::new(AtomicU64::new(0));
            let audio = {
                let (table, plugin) = (table.clone(), plugin.clone());
                thread::spawn(move || {
                    plugin.store(1, Ordering::Relaxed);
                    table.advance(0, 4);
                })
            };
            if table.turn_of(0) == 4 {
                assert_eq!(plugin.load(Ordering::Relaxed), 1);
            }
            audio.join().expect("the block");
        });
    }
}
