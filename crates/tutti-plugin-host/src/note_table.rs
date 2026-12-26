//! The active-note table: which notes the plugin has been told to start and not yet to stop, and
//! the order a block's notes go to it in.
//!
//! A note the plugin is given without an id cannot be told from another on its key: VST 3 has only
//! `noteId = -1` and CLAP's `-1` is a wildcard that names every note on the key. So a note-on with
//! no id gets one here, and a note-off with no id takes the id of the oldest matching note.
//!
//! A block's other events go through [`resolve`](NoteTable::resolve) with its notes: it puts
//! everything a block has at one offset in the order the plugin is to hear it, and aims a note
//! expression with no id at a note.
//!
//! The table changes only with a block that ran: [`resolve`](NoteTable::resolve) makes a block's
//! changes, [`commit`](NoteTable::commit) keeps them and [`roll_back`](NoteTable::roll_back) undoes
//! them. Nothing here allocates.

use tutti_events::Timed;
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_plugin_types::{Expression, NoteId};
use tutti_units::{Samples, Velocity};

/// A note starting or stopping, on its way to the plugin.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Note {
    pub(crate) on: bool,
    pub(crate) port: u16,
    pub(crate) channel: u16,
    pub(crate) key: NoteNumber,
    pub(crate) velocity: Velocity,
    pub(crate) id: Option<NoteId>,
    /// Set on a note-off once it has stopped a note of the table and is in the block's list.
    pub(crate) matched: bool,
}

/// One event of a block, on its way to the plugin.
#[derive(Debug, Clone, Copy)]
pub(crate) enum BlockEvent {
    Note(Note),
    Choke {
        port: u16,
        channel: u16,
        key: NoteNumber,
        /// `None` for every note of the key.
        id: Option<NoteId>,
    },
    Expression {
        port: u16,
        channel: u16,
        key: NoteNumber,
        id: Option<NoteId>,
        expression: Expression,
    },
    /// A channel voice message that is no note.
    Midi {
        port: u16,
        channel: u16,
        message: Message,
    },
    /// The bytes are at `start..start + len` of the block's.
    SysEx {
        port: u16,
        start: usize,
        len: usize,
    },
}

impl BlockEvent {
    /// Whether the event is for one note, and so follows the note-ons at its offset.
    fn targets_note(&self) -> bool {
        matches!(
            self,
            BlockEvent::Expression { .. }
                | BlockEvent::Midi {
                    message: Message::PolyphonicKeyPressure { .. },
                    ..
                }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Started by a block that ran.
    Sounding,
    /// Started by the block being made.
    Starting,
    /// Stopped by the block being made.
    Stopping,
    /// Owed a note-off since a reset, which the next block that runs sends.
    Reset,
}

#[derive(Debug, Clone, Copy)]
struct ActiveNote {
    port: u16,
    channel: u16,
    key: NoteNumber,
    id: NoteId,
    state: State,
}

impl ActiveNote {
    fn playing(&self) -> bool {
        matches!(self.state, State::Sounding | State::Starting)
    }
}

pub(crate) struct NoteTable {
    /// Oldest first. Its room is twice `most`: beside the playing notes, those the block stops or
    /// owes a note-off.
    notes: Vec<ActiveNote>,
    /// The most playing notes.
    most: usize,
    /// The next id to give, counting down so that it meets an app's own ids, which tend to count
    /// up, late.
    next_id: i32,
    /// The note-ons that went to the plugin with the table full.
    untracked: u64,
}

impl NoteTable {
    pub(crate) fn new(most: usize) -> NoteTable {
        NoteTable {
            notes: Vec::with_capacity(most.saturating_mul(2)),
            most,
            next_id: i32::MAX,
            untracked: 0,
        }
    }

    pub(crate) fn untracked(&self) -> u64 {
        self.untracked
    }

    /// Writes a block's events to `out` as the plugin is to hear them, which `out` has room for: a
    /// note-off at offset 0 for every note a reset stopped, and then `pushed`, which is sorted by
    /// offset. At one offset come the system exclusive messages, the channel messages that are for
    /// no one note, the note-offs of notes already playing, the note-ons and chokes in the order
    /// they were pushed, what is for one note (expressions and key pressure), and then the other
    /// note-offs. So a key struck again is released first, a choke cuts the notes pushed before it
    /// and none after, a note's expression follows its note-on, and a note that starts and stops at
    /// one offset still stops.
    pub(crate) fn resolve(
        &mut self,
        pushed: &mut [Timed<BlockEvent>],
        out: &mut Vec<Timed<BlockEvent>>,
    ) {
        out.clear();
        for note in self.notes.iter().filter(|n| n.state == State::Reset) {
            let off = Note {
                on: false,
                port: note.port,
                channel: note.channel,
                key: note.key,
                velocity: Velocity::clamped(0.0),
                id: Some(note.id),
                matched: true,
            };
            out.push(Timed::new(Samples::ZERO, BlockEvent::Note(off)));
        }
        for at_one_offset in pushed.chunk_by_mut(|a, b| a.offset == b.offset) {
            let sysex = |t: &&Timed<BlockEvent>| matches!(t.value, BlockEvent::SysEx { .. });
            out.extend(at_one_offset.iter().filter(sysex).copied());
            let channel = |t: &&Timed<BlockEvent>| {
                matches!(t.value, BlockEvent::Midi { .. }) && !t.value.targets_note()
            };
            out.extend(at_one_offset.iter().filter(channel).copied());
            for timed in at_one_offset.iter_mut() {
                if let BlockEvent::Note(off) = &mut timed.value
                    && !off.on
                    && let Some(id) = self.stop(off)
                {
                    off.id = Some(id);
                    off.matched = true;
                    out.push(*timed);
                }
            }
            for timed in at_one_offset.iter() {
                match timed.value {
                    BlockEvent::Note(on) if on.on => {
                        let on = BlockEvent::Note(self.start(on));
                        out.push(Timed::new(timed.offset, on));
                    }
                    BlockEvent::Choke {
                        port,
                        channel,
                        key,
                        id,
                    } => {
                        self.choke(port, channel, key, id);
                        out.push(*timed);
                    }
                    _ => {}
                }
            }
            for timed in at_one_offset.iter().filter(|t| t.value.targets_note()) {
                out.push(Timed::new(timed.offset, self.resolve_note(timed.value)));
            }
            for timed in at_one_offset.iter() {
                if let BlockEvent::Note(off) = timed.value
                    && !off.on
                    && !off.matched
                {
                    let id = self.stop(&off).or(off.id);
                    let off = BlockEvent::Note(Note { id, ..off });
                    out.push(Timed::new(timed.offset, off));
                }
            }
        }
    }

    /// An expression with no id takes that of the oldest playing note on its port, channel and key,
    /// when there is one.
    fn resolve_note(&self, mut event: BlockEvent) -> BlockEvent {
        if let BlockEvent::Expression {
            port,
            channel,
            key,
            id,
            ..
        } = &mut event
            && id.is_none()
        {
            *id = self
                .oldest(*port, *channel, *key, None)
                .map(|at| self.notes[at].id);
        }
        event
    }

    /// Where the oldest playing note on `port`, `channel` and `key` is, with `id` when one is
    /// given.
    fn oldest(
        &self,
        port: u16,
        channel: u16,
        key: NoteNumber,
        id: Option<NoteId>,
    ) -> Option<usize> {
        self.notes.iter().position(|n| {
            n.playing()
                && (n.port, n.channel, n.key) == (port, channel, key)
                && id.is_none_or(|id| id == n.id)
        })
    }

    /// Takes a note-on into the table, giving it an id when it has none. With the table full it
    /// goes as it is.
    fn start(&mut self, note: Note) -> Note {
        if self.notes.iter().filter(|n| n.playing()).count() >= self.most {
            self.untracked = self.untracked.saturating_add(1);
            return note;
        }
        let id = note.id.unwrap_or_else(|| self.unused_id());
        self.notes.push(ActiveNote {
            port: note.port,
            channel: note.channel,
            key: note.key,
            id,
            state: State::Starting,
        });
        Note {
            id: Some(id),
            ..note
        }
    }

    /// The id of the oldest playing note `off` names, which the block now stops: the one with its
    /// id on its port, channel and key, or the oldest there when it has no id.
    fn stop(&mut self, off: &Note) -> Option<NoteId> {
        let at = self.oldest(off.port, off.channel, off.key, off.id)?;
        let id = self.notes[at].id;
        self.stop_at(at);
        Some(id)
    }

    /// The block now stops every playing note on `port`, `channel` and `key`, those with `id` when
    /// one is given. Each turn takes one note out of the playing ones.
    fn choke(&mut self, port: u16, channel: u16, key: NoteNumber, id: Option<NoteId>) {
        while let Some(at) = self.oldest(port, channel, key, id) {
            self.stop_at(at);
        }
    }

    /// The block stops the playing note at `at`.
    fn stop_at(&mut self, at: usize) {
        if self.notes[at].state == State::Starting {
            self.notes.remove(at);
        } else {
            self.notes[at].state = State::Stopping;
        }
    }

    /// An id no note of the table has. It takes at most one try more than the table has notes.
    fn unused_id(&mut self) -> NoteId {
        loop {
            let id = NoteId::new(self.next_id).expect("the counter is never negative");
            self.next_id = match self.next_id {
                0 => i32::MAX,
                n => n - 1,
            };
            if !self.notes.iter().any(|n| n.id == id) {
                return id;
            }
        }
    }

    /// The block ran: what it stopped is gone, and what it started sounds.
    pub(crate) fn commit(&mut self) {
        self.notes
            .retain(|n| !matches!(n.state, State::Stopping | State::Reset));
        for note in &mut self.notes {
            note.state = State::Sounding;
        }
    }

    /// The block did not run: the table is as it was before it.
    pub(crate) fn roll_back(&mut self) {
        self.notes.retain(|n| n.state != State::Starting);
        for note in &mut self.notes {
            if note.state == State::Stopping {
                note.state = State::Sounding;
            }
        }
    }

    /// Every sounding note is owed a note-off.
    pub(crate) fn reset(&mut self) {
        for note in &mut self.notes {
            note.state = State::Reset;
        }
    }

    /// The plugin ended the notes these name (CLAP `NOTE_END`), `None` naming any.
    pub(crate) fn end(
        &mut self,
        port: Option<u16>,
        channel: Option<u16>,
        key: Option<NoteNumber>,
        id: Option<NoteId>,
    ) {
        self.notes.retain(|n| {
            !(port.is_none_or(|port| port == n.port)
                && channel.is_none_or(|channel| channel == n.channel)
                && key.is_none_or(|key| key == n.key)
                && id.is_none_or(|id| id == n.id))
        });
    }
}
