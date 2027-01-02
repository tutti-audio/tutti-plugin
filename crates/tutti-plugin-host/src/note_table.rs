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
    fn is_note_on(&self) -> bool {
        matches!(self, BlockEvent::Note(note) if note.on)
    }

    /// The note an expression or a key pressure is for, and so follows.
    fn target(&self) -> Option<Target> {
        match *self {
            BlockEvent::Expression {
                port,
                channel,
                key,
                id,
                ..
            } => Some(Target {
                port,
                channel,
                key,
                id,
            }),
            BlockEvent::Midi {
                port,
                channel,
                message: Message::PolyphonicKeyPressure { note, .. },
            } => Some(Target {
                port,
                channel,
                key: note,
                id: None,
            }),
            _ => None,
        }
    }
}

/// What names the note an event is for.
struct Target {
    port: u16,
    channel: u16,
    key: NoteNumber,
    id: Option<NoteId>,
}

impl Target {
    fn is_for(&self, on: &Note) -> bool {
        (self.port, self.channel, self.key) == (on.port, on.channel, on.key)
            && self.id.is_none_or(|id| on.id == Some(id))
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
    /// While a block's events are resolved, what waits for its note-on.
    waiting: Vec<Timed<BlockEvent>>,
}

impl NoteTable {
    /// A table of `most` playing notes, for blocks of at most `events` pushed events.
    pub(crate) fn new(most: usize, events: usize) -> NoteTable {
        NoteTable {
            notes: Vec::with_capacity(most.saturating_mul(2)),
            most,
            next_id: i32::MAX,
            untracked: 0,
            waiting: Vec::with_capacity(events),
        }
    }

    pub(crate) fn untracked(&self) -> u64 {
        self.untracked
    }

    /// Writes a block's events to `out` as the plugin is to hear them, which `out` has room for: a
    /// note-off at offset 0 for every note a reset stopped, and then `pushed`, which is sorted by
    /// offset.
    ///
    /// The events of one offset go in the order they were pushed, with two exceptions, since what
    /// comes from two wires at one frame has no order in time. A key struck again is released
    /// first: a note-off of a note that was sounding before this offset goes ahead of the note-ons
    /// of its key. And a note starts with the controllers of its frame: a channel message or a
    /// system exclusive message goes ahead of the note-ons pushed before it, but not past a
    /// note-off, a choke or another such message. An expression or key pressure pushed before the
    /// note-on it is for, with no note of the key playing, follows that note-on.
    pub(crate) fn resolve(
        &mut self,
        pushed: &[Timed<BlockEvent>],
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
            };
            out.push(Timed::new(Samples::ZERO, BlockEvent::Note(off)));
        }
        for at_one_offset in pushed.chunk_by(|a, b| a.offset == b.offset) {
            let from = out.len();
            for (at, &timed) in at_one_offset.iter().enumerate() {
                let offset = timed.offset;
                match timed.value {
                    BlockEvent::Note(on) if on.on => {
                        let on = self.start(on);
                        out.push(Timed::new(offset, BlockEvent::Note(on)));
                        self.give_waiting(&on, out);
                    }
                    BlockEvent::Note(off) => self.release(offset, off, from, out),
                    BlockEvent::Choke {
                        port,
                        channel,
                        key,
                        id,
                    } => {
                        self.choke(port, channel, key, id);
                        out.push(timed);
                    }
                    event => match event.target() {
                        Some(target) if self.comes_later(&target, &at_one_offset[at + 1..]) => {
                            self.waiting.push(timed);
                        }
                        Some(_) => out.push(Timed::new(offset, self.resolve_note(event))),
                        None => {
                            let passed = out[from..]
                                .iter()
                                .rev()
                                .take_while(|t| t.value.is_note_on() || t.value.target().is_some())
                                .count();
                            out.insert(out.len() - passed, timed);
                        }
                    },
                }
            }
            // Those whose note-on never came to them.
            for &timed in &self.waiting {
                out.push(Timed::new(timed.offset, self.resolve_note(timed.value)));
            }
            self.waiting.clear();
        }
    }

    /// Puts a note-off into `out`, whose events of this offset begin at `from`.
    fn release(
        &mut self,
        offset: Samples,
        off: Note,
        from: usize,
        out: &mut Vec<Timed<BlockEvent>>,
    ) {
        let started = |id| {
            out[from..]
                .iter()
                .any(|t| matches!(t.value, BlockEvent::Note(on) if on.on && on.id == Some(id)))
        };
        let was_sounding = self
            .oldest(off.port, off.channel, off.key, off.id)
            .is_some_and(|at| !started(self.notes[at].id));
        let id = self.stop(&off).or(off.id);
        let of_key = |t: &Timed<BlockEvent>| {
            matches!(t.value, BlockEvent::Note(on)
                if on.on && (on.port, on.channel, on.key) == (off.port, off.channel, off.key))
        };
        let at = out[from..]
            .iter()
            .position(of_key)
            .filter(|_| was_sounding)
            .map_or(out.len(), |at| from + at);
        let off = BlockEvent::Note(Note { id, ..off });
        out.insert(at, Timed::new(offset, off));
    }

    /// Whether what is for `target` is to wait for a note-on in `later`: no note of its key plays.
    fn comes_later(&self, target: &Target, later: &[Timed<BlockEvent>]) -> bool {
        self.oldest(target.port, target.channel, target.key, target.id)
            .is_none()
            && later
                .iter()
                .any(|t| matches!(t.value, BlockEvent::Note(on) if on.on && target.is_for(&on)))
    }

    /// Puts after the note-on `on` what was waiting for it.
    fn give_waiting(&mut self, on: &Note, out: &mut Vec<Timed<BlockEvent>>) {
        let mut at = 0;
        while let Some(&timed) = self.waiting.get(at) {
            if timed.value.target().is_some_and(|target| target.is_for(on)) {
                self.waiting.remove(at);
                out.push(Timed::new(timed.offset, self.resolve_note(timed.value)));
            } else {
                at += 1;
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

#[cfg(test)]
mod tests {
    use tutti_midi1::U7;
    use tutti_midi1::control_change::ControllerNumber;

    use super::*;

    /// What is pushed at one offset in the trial: notes of two keys and two controllers.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Pushed {
        On(u8),
        Off(u8),
        Controller(u8),
        Choke(u8),
    }

    const ALPHABET: [Pushed; 7] = [
        Pushed::On(40),
        Pushed::Off(40),
        Pushed::On(41),
        Pushed::Off(41),
        Pushed::Controller(1),
        Pushed::Controller(64),
        Pushed::Choke(40),
    ];

    fn key(key: u8) -> NoteNumber {
        NoteNumber::new(key).expect("a key")
    }

    /// The event, with `value` telling one controller message from another.
    fn event(pushed: Pushed, value: u8) -> Timed<BlockEvent> {
        let value = match pushed {
            Pushed::On(k) | Pushed::Off(k) => BlockEvent::Note(Note {
                on: matches!(pushed, Pushed::On(_)),
                port: 0,
                channel: 0,
                key: key(k),
                velocity: Velocity::clamped(1.0),
                id: None,
            }),
            Pushed::Choke(k) => BlockEvent::Choke {
                port: 0,
                channel: 0,
                key: key(k),
                id: None,
            },
            Pushed::Controller(number) => BlockEvent::Midi {
                port: 0,
                channel: 0,
                message: Message::ControlChange {
                    controller: ControllerNumber::new(number).expect("a controller"),
                    value: U7::new(value).expect("a data byte"),
                },
            },
        };
        Timed::new(Samples::ZERO, value)
    }

    fn controllers(events: &[Timed<BlockEvent>]) -> Vec<(u8, u8)> {
        events
            .iter()
            .filter_map(|t| match t.value {
                BlockEvent::Midi {
                    message: Message::ControlChange { controller, value },
                    ..
                } => Some((controller.get(), value.get())),
                _ => None,
            })
            .collect()
    }

    /// Runs `pushed` at one offset over notes of `before`, and holds it against a simple model.
    fn check(before: &[u8], pushed: &[Pushed]) {
        let mut table = NoteTable::new(8, 8);
        let mut out = Vec::with_capacity(16);
        let on: Vec<_> = before.iter().map(|&k| event(Pushed::On(k), 0)).collect();
        table.resolve(&on, &mut out);
        table.commit();
        // The model: how many notes of each key are held, in the order pushed.
        let mut held = before.to_vec();
        for &p in pushed {
            match p {
                Pushed::On(k) => held.push(k),
                Pushed::Off(k) => {
                    if let Some(at) = held.iter().position(|&h| h == k) {
                        held.remove(at);
                    }
                }
                Pushed::Controller(_) => {}
                Pushed::Choke(k) => held.retain(|&h| h != k),
            }
        }
        // The plugin: notes by their ids.
        let mut sounding = Vec::new();
        for t in &out {
            if let BlockEvent::Note(note) = t.value {
                sounding.push((note.id, note.key.get()));
            }
        }
        let events: Vec<_> = (0u8..).zip(pushed).map(|(n, &p)| event(p, n + 1)).collect();
        table.resolve(&events, &mut out);
        table.commit();
        let told = || format!("{before:?} then {pushed:?} gave {out:?}");
        assert_eq!(out.len(), events.len(), "{}", told());
        for t in &out {
            if let BlockEvent::Choke { key, .. } = t.value {
                sounding.retain(|&(_, k)| k != key.get());
            }
            let BlockEvent::Note(note) = t.value else {
                continue;
            };
            if note.on {
                sounding.push((note.id, note.key.get()));
            } else if let Some(at) = sounding.iter().position(|&(id, _)| id == note.id) {
                sounding.remove(at);
            }
        }
        let mut heard: Vec<u8> = sounding.iter().map(|&(_, k)| k).collect();
        heard.sort_unstable();
        held.sort_unstable();
        assert_eq!(heard, held, "{}", told());
        // Controllers keep their order, so each ends at its last value.
        assert_eq!(controllers(&out), controllers(&events), "{}", told());

        let value_at = |wanted: u8| {
            out.iter()
                .position(|t| {
                    controllers(std::slice::from_ref(t)).first().map(|c| c.1) == Some(wanted)
                })
                .expect("the message")
        };
        let mut sounded_before = before.to_vec();
        for (at, &p) in pushed.iter().enumerate() {
            match p {
                // A key struck again is released first.
                Pushed::Off(k) => {
                    if let Some(i) = sounded_before.iter().position(|&h| h == k) {
                        sounded_before.remove(i);
                        let ons = |t: &Timed<BlockEvent>| matches!(t.value, BlockEvent::Note(n) if n.on && n.key.get() == k);
                        let offs = |t: &Timed<BlockEvent>| matches!(t.value, BlockEvent::Note(n) if !n.on && n.key.get() == k);
                        let first_on = out.iter().position(ons);
                        let released = out.iter().position(offs).expect("the off");
                        assert!(first_on.is_none_or(|on| released < on), "{}", told());
                    }
                }
                // A note starts with the controllers pushed after it with no note-off between.
                Pushed::On(k) => {
                    let which = pushed[..at].iter().filter(|&&p| p == Pushed::On(k)).count();
                    let started = out
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| matches!(t.value, BlockEvent::Note(n) if n.on && n.key.get() == k))
                        .nth(which)
                        .expect("the on")
                        .0;
                    for (later, &p) in pushed.iter().enumerate().skip(at + 1) {
                        match p {
                            Pushed::Off(_) | Pushed::Choke(_) => break,
                            Pushed::Controller(_) => {
                                let value = u8::try_from(later + 1).expect("short");
                                assert!(value_at(value) < started, "{}", told());
                            }
                            Pushed::On(_) => {}
                        }
                    }
                }
                Pushed::Controller(_) => {}
                Pushed::Choke(k) => sounded_before.retain(|&h| h != k),
            }
        }
    }

    /// Every sequence of up to six events at one offset, over no note, one and two of a key.
    #[test]
    fn one_offset_goes_as_pushed_but_for_restrikes_and_controllers() {
        let befores: [&[u8]; 4] = [&[], &[40], &[40, 40], &[40, 41]];
        for before in befores {
            for length in 1..=6 {
                for number in 0..ALPHABET.len().pow(length) {
                    let mut left = number;
                    let pushed: Vec<_> = (0..length)
                        .map(|_| {
                            let next = ALPHABET[left % ALPHABET.len()];
                            left /= ALPHABET.len();
                            next
                        })
                        .collect();
                    check(before, &pushed);
                }
            }
        }
    }
}
