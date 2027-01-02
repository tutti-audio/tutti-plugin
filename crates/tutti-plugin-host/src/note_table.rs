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
//! A block can hold thousands of events at one offset, on the audio thread, so nothing here looks
//! through the events or the notes once for each event: a key's notes and what an offset has of a
//! key are found by the key.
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

    /// Whether it is a channel mode message that ends notes: all sound or all notes off, and
    /// those that do that too.
    fn ends_notes(&self) -> bool {
        matches!(self, BlockEvent::Midi { message: Message::ControlChange { controller, .. }, .. }
            if matches!(controller.get(), 120 | 123..=127))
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
    /// Started and stopped by the block being made.
    Gone,
}

#[derive(Debug, Clone, Copy)]
struct ActiveNote {
    port: u16,
    channel: u16,
    key: NoteNumber,
    id: NoteId,
    state: State,
    /// The offset of a block that it started at, counted over all blocks.
    since: u64,
    /// The next note of its key, while a block is resolved.
    next: u32,
}

impl ActiveNote {
    fn playing(&self) -> bool {
        matches!(self.state, State::Sounding | State::Starting)
    }
}

/// No index.
const NONE: u32 = u32::MAX;
const CHANNELS: usize = 16;
const KEYS: usize = 128;

/// What is known of one key of one channel of a port.
#[derive(Debug, Clone, Copy)]
struct KeyState {
    /// The block the notes are linked for.
    block: u64,
    /// Its playing notes, oldest first, as indices of `notes`.
    first: u32,
    last: u32,
    /// The offset of a block that the rest is for.
    offset: u64,
    /// Its first note-on in the offset's list.
    first_on: u32,
    has_later_on: bool,
    /// The first and the last of what waits for a note-on of it and names no id, as indices of the
    /// offset's events.
    waiting: u32,
    waiting_last: u32,
}

const NO_KEY: KeyState = KeyState {
    block: 0,
    first: NONE,
    last: NONE,
    offset: 0,
    first_on: NONE,
    has_later_on: false,
    waiting: NONE,
    waiting_last: NONE,
};

/// One event of the list being made for an offset, linked to those beside it.
#[derive(Clone, Copy)]
struct Link {
    event: Timed<BlockEvent>,
    before: u32,
    after: u32,
}

/// The list of one offset, which takes an event anywhere at no cost.
struct List {
    links: Vec<Link>,
    first: u32,
    last: u32,
}

impl List {
    fn clear(&mut self) {
        self.links.clear();
        (self.first, self.last) = (NONE, NONE);
    }

    /// Puts `event` ahead of the link `after`, or at the end with [`NONE`], and returns its link.
    fn insert(&mut self, event: Timed<BlockEvent>, after: u32) -> u32 {
        let at = index(self.links.len());
        let before = match self.links.get(after as usize) {
            Some(link) => link.before,
            None => self.last,
        };
        self.links.push(Link {
            event,
            before,
            after,
        });
        match self.links.get_mut(before as usize) {
            Some(link) => link.after = at,
            None => self.first = at,
        }
        match self.links.get_mut(after as usize) {
            Some(link) => link.before = at,
            None => self.last = at,
        }
        at
    }

    fn push(&mut self, event: Timed<BlockEvent>) -> u32 {
        self.insert(event, NONE)
    }

    fn write(&self, out: &mut Vec<Timed<BlockEvent>>) {
        let mut at = self.first;
        while let Some(link) = self.links.get(at as usize) {
            out.push(link.event);
            at = link.after;
        }
    }
}

fn index(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(NONE)
}

/// What waits for the note-on with an id it names.
#[derive(Debug, Clone, Copy)]
struct Named {
    key: u32,
    id: NoteId,
    /// Its index among the offset's events.
    at: u32,
}

/// What one offset needs while it is resolved.
struct Scratch {
    list: List,
    /// For each of the offset's events, whether it waits for its note-on.
    is_waiting: Vec<bool>,
    /// For each that waits and names no id, the next of its key.
    next: Vec<u32>,
    /// Those that may wait and name an id, by key, id and place.
    named: Vec<Named>,
    /// At the first of each key and id in `named`, how far they have been looked at.
    read: Vec<u32>,
}

pub(crate) struct NoteTable {
    /// Oldest first. Beside the playing notes, those the block stops or owes a note-off, and those
    /// it started and stopped.
    notes: Vec<ActiveNote>,
    /// The most playing notes.
    most: usize,
    /// The id and the key of each playing note, in order, while a block is resolved: whether an id
    /// is there at all is found without a look at every note.
    ids: Vec<(i32, u32)>,
    /// The next id to give, counting down so that it meets an app's own ids, which tend to count
    /// up, late.
    next_id: i32,
    /// The highest id a note came with.
    highest_named: i32,
    /// Whether `next_id` has been round once.
    has_wrapped: bool,
    /// The note-ons that went to the plugin with the table full.
    untracked: u64,
    /// One for each key of each channel of each port.
    keys: Box<[KeyState]>,
    /// The blocks and the offsets resolved, which tell what in `keys` is current.
    blocks: u64,
    offsets: u64,
    scratch: Scratch,
    /// How many notes and links have been looked at, for the trial of the cost.
    #[cfg(test)]
    steps: u64,
}

impl NoteTable {
    /// A table of `most` playing notes, for blocks of at most `events` pushed events on one port.
    pub(crate) fn new(most: usize, events: usize) -> NoteTable {
        NoteTable {
            notes: Vec::with_capacity(most.saturating_mul(2).saturating_add(events)),
            most,
            ids: Vec::with_capacity(most),
            next_id: i32::MAX,
            highest_named: -1,
            has_wrapped: false,
            untracked: 0,
            keys: vec![NO_KEY; CHANNELS * KEYS].into_boxed_slice(),
            blocks: 0,
            offsets: 0,
            #[cfg(test)]
            steps: 0,
            scratch: Scratch {
                list: List {
                    links: Vec::with_capacity(events),
                    first: NONE,
                    last: NONE,
                },
                is_waiting: Vec::with_capacity(events),
                next: Vec::with_capacity(events),
                named: Vec::with_capacity(events),
                read: Vec::with_capacity(events),
            },
        }
    }

    /// The same for `ports` event input ports.
    pub(crate) fn with_ports(mut self, ports: usize) -> NoteTable {
        self.keys = vec![NO_KEY; ports.max(1) * CHANNELS * KEYS].into_boxed_slice();
        self
    }

    /// Counts a look at a note or a link.
    fn step(&mut self) {
        #[cfg(test)]
        {
            self.steps += 1;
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
    /// note-off, a choke or another such message. A channel mode message that ends notes
    /// (controllers 120 and 123 to 127) stays where it was pushed, and nothing passes it. An expression or key pressure pushed before the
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
        self.link_notes();
        for at_one_offset in pushed.chunk_by(|a, b| a.offset == b.offset) {
            self.resolve_offset(at_one_offset);
            self.scratch.list.write(out);
        }
    }

    /// Links the playing notes of each key, for the block that is resolved.
    fn link_notes(&mut self) {
        self.blocks += 1;
        self.ids.clear();
        for at in 0..self.notes.len() {
            if self.notes[at].playing() {
                let key = self.link(at);
                self.ids.push((self.notes[at].id.get(), index(key)));
            }
        }
        self.ids.sort_unstable();
    }

    /// Where `keys` has the key, which a port or a channel the table was not made for has not.
    fn key_at(&self, port: u16, channel: u16, key: NoteNumber) -> usize {
        let channel = usize::from(channel).min(CHANNELS - 1);
        let at = (usize::from(port) * CHANNELS + channel) * KEYS + usize::from(key.get());
        at.min(self.keys.len() - 1)
    }

    /// Puts the note at `at` last among those of its key.
    fn link(&mut self, at: usize) -> usize {
        let note = self.notes[at];
        let key_at = self.key_at(note.port, note.channel, note.key);
        let blocks = self.blocks;
        let key = &mut self.keys[key_at];
        if key.block != blocks {
            (key.block, key.first, key.last) = (blocks, NONE, NONE);
        }
        self.notes[at].next = NONE;
        match self.notes.get_mut(key.last as usize) {
            Some(last) => last.next = index(at),
            None => key.first = index(at),
        }
        key.last = index(at);
        key_at
    }

    /// The state of a key for the offset that is resolved.
    fn at_offset(&mut self, key: usize) -> &mut KeyState {
        let offsets = self.offsets;
        let key = &mut self.keys[key];
        if key.offset != offsets {
            key.offset = offsets;
            key.first_on = NONE;
            key.has_later_on = false;
            (key.waiting, key.waiting_last) = (NONE, NONE);
        }
        key
    }

    /// Makes the list of the events of one offset.
    fn resolve_offset(&mut self, events: &[Timed<BlockEvent>]) {
        self.offsets += 1;
        self.scratch.list.clear();
        self.scratch.named.clear();
        self.scratch.is_waiting.clear();
        self.scratch.is_waiting.resize(events.len(), false);
        self.scratch.next.clear();
        self.scratch.next.resize(events.len(), NONE);
        // From the back: which expressions and key pressures have a note-on of their key to come.
        for (at, timed) in events.iter().enumerate().rev() {
            if let BlockEvent::Note(on) = timed.value
                && on.on
            {
                let key = self.key_at(on.port, on.channel, on.key);
                self.at_offset(key).has_later_on = true;
            } else if let Some(target) = timed.value.target() {
                let key = self.key_at(target.port, target.channel, target.key);
                let may_wait = self.at_offset(key).has_later_on;
                self.scratch.is_waiting[at] = may_wait;
                if let (true, Some(id)) = (may_wait, target.id) {
                    self.scratch.named.push(Named {
                        key: index(key),
                        id,
                        at: index(at),
                    });
                }
            }
        }
        // Sorted once: no place is looked for while the events are gone through.
        self.scratch
            .named
            .sort_unstable_by_key(|n| (n.key, n.id.get(), n.at));
        self.scratch.read.clear();
        self.scratch.read.resize(self.scratch.named.len(), 0);
        // The first of the note-ons and what follows them that end the list, which a channel
        // message goes ahead of.
        let mut run = NONE;
        // The link of the last channel mode message that ends notes, which nothing passes.
        let mut wall = None;
        for (at, &timed) in events.iter().enumerate() {
            self.step();
            let offset = timed.offset;
            match timed.value {
                BlockEvent::Note(on) if on.on => {
                    let key = self.key_at(on.port, on.channel, on.key);
                    let on = self.start(on);
                    let link = self
                        .scratch
                        .list
                        .push(Timed::new(offset, BlockEvent::Note(on)));
                    run = run.min(link);
                    let state = self.at_offset(key);
                    if state.first_on == NONE || wall.is_some_and(|wall| state.first_on < wall) {
                        state.first_on = link;
                    }
                    self.give_waiting(key, &on, at, events);
                }
                BlockEvent::Note(off) => {
                    let (off, ahead_of) = self.release(off, wall);
                    let off = Timed::new(offset, BlockEvent::Note(off));
                    self.scratch.list.insert(off, ahead_of);
                    // Links of note-ons are in the order of their places, so the later of two is
                    // the greater. A note-off put among the run ends it there.
                    run = match ahead_of {
                        NONE => NONE,
                        on if run != NONE => run.max(on),
                        _ => NONE,
                    };
                }
                BlockEvent::Choke {
                    port,
                    channel,
                    key,
                    id,
                } => {
                    self.choke(port, channel, key, id);
                    self.scratch.list.push(timed);
                    run = NONE;
                }
                event => match event.target() {
                    Some(target) => {
                        let key = self.key_at(target.port, target.channel, target.key);
                        if self.scratch.is_waiting[at] && self.oldest(key, target.id).is_none() {
                            // Those that name an id are in `named` already.
                            if target.id.is_none() {
                                self.wait(key, at);
                            }
                        } else {
                            self.scratch.is_waiting[at] = false;
                            let event = Timed::new(offset, self.resolve_note(event));
                            let link = self.scratch.list.push(event);
                            run = run.min(link);
                        }
                    }
                    None if event.ends_notes() => {
                        wall = Some(self.scratch.list.push(timed));
                        run = NONE;
                    }
                    None => {
                        self.scratch.list.insert(timed, run);
                    }
                },
            }
        }
        // Those whose note-on never came to them.
        for (at, &timed) in events.iter().enumerate() {
            if self.scratch.is_waiting[at] {
                let event = Timed::new(timed.offset, self.resolve_note(timed.value));
                self.scratch.list.push(event);
            }
        }
    }

    /// Stops what a note-off names, and returns it with the link it goes ahead of: that of the
    /// first note-on of its key when the note was sounding before this offset, and else [`NONE`].
    fn release(&mut self, off: Note, wall: Option<u32>) -> (Note, u32) {
        let key = self.key_at(off.port, off.channel, off.key);
        let found = self.oldest(key, off.id);
        let mut ahead_of = NONE;
        let mut id = off.id;
        if let Some(at) = found {
            if self.notes[at].since != self.offsets {
                let first = self.at_offset(key).first_on;
                if wall.is_none_or(|wall| first > wall) {
                    ahead_of = first;
                }
            }
            id = Some(self.notes[at].id);
            self.stop_at(at);
        }
        (Note { id, ..off }, ahead_of)
    }

    /// Keeps the event at `at` of the offset's, which names no id, until a note-on of its key.
    fn wait(&mut self, key: usize, at: usize) {
        let at = index(at);
        let last = std::mem::replace(&mut self.at_offset(key).waiting_last, at);
        match self.scratch.next.get_mut(last as usize) {
            Some(next) => *next = at,
            None => self.at_offset(key).waiting = at,
        }
    }

    /// Puts after the note-on `on`, the event at `at` of the offset's, what was waiting for it: in
    /// the order pushed, those that name no id and then those that name its id.
    fn give_waiting(&mut self, key: usize, on: &Note, at: usize, events: &[Timed<BlockEvent>]) {
        let state = self.at_offset(key);
        let mut waiting = std::mem::replace(&mut state.waiting, NONE);
        state.waiting_last = NONE;
        while (waiting as usize) < events.len() {
            self.give(events, waiting as usize);
            waiting = self.scratch.next[waiting as usize];
        }
        let Some(id) = on.id else {
            return;
        };
        let wanted = (index(key), id.get());
        let first = self
            .scratch
            .named
            .partition_point(|n| (n.key, n.id.get()) < wanted);
        let Some(&read) = self.scratch.read.get(first) else {
            return;
        };
        let mut place = first.max(read as usize);
        while let Some(&named) = self.scratch.named.get(place)
            && (named.key, named.id.get()) == wanted
            // The later ones have not been come to.
            && (named.at as usize) < at
        {
            self.step();
            if self.scratch.is_waiting[named.at as usize] {
                self.give(events, named.at as usize);
            }
            place += 1;
        }
        self.scratch.read[first] = index(place);
    }

    fn give(&mut self, events: &[Timed<BlockEvent>], at: usize) {
        self.step();
        self.scratch.is_waiting[at] = false;
        let event = Timed::new(events[at].offset, self.resolve_note(events[at].value));
        self.scratch.list.push(event);
    }

    /// An expression with no id takes that of the oldest playing note on its port, channel and key,
    /// when there is one.
    fn resolve_note(&mut self, mut event: BlockEvent) -> BlockEvent {
        if let BlockEvent::Expression {
            port,
            channel,
            key,
            id,
            ..
        } = &mut event
            && id.is_none()
        {
            let key = self.key_at(*port, *channel, *key);
            *id = self.oldest(key, None).map(|at| self.notes[at].id);
        }
        event
    }

    /// Where the oldest playing note of the key at `key` is, with `id` when one is given. Those
    /// that play no more are dropped from the key's notes on the way.
    fn oldest(&mut self, key: usize, id: Option<NoteId>) -> Option<usize> {
        if self.keys[key].block != self.blocks
            || id.is_some_and(|id| self.ids.binary_search(&(id.get(), index(key))).is_err())
        {
            return None;
        }
        let mut before = NONE;
        let mut at = self.keys[key].first;
        while let Some(&note) = self.notes.get(at as usize) {
            self.step();
            if !note.playing() {
                match self.notes.get_mut(before as usize) {
                    Some(before) => before.next = note.next,
                    None => self.keys[key].first = note.next,
                }
                if self.keys[key].last == at {
                    self.keys[key].last = before;
                }
            } else if id.is_none_or(|id| id == note.id) {
                return Some(at as usize);
            } else {
                before = at;
            }
            at = note.next;
        }
        None
    }

    /// Takes a note-on into the table, giving it an id when it has none. With the table full it
    /// goes as it is.
    fn start(&mut self, note: Note) -> Note {
        if self.ids.len() >= self.most || self.notes.len() == self.notes.capacity() {
            self.untracked = self.untracked.saturating_add(1);
            return note;
        }
        let id = match note.id {
            Some(id) => {
                self.highest_named = self.highest_named.max(id.get());
                id
            }
            None => self.unused_id(),
        };
        self.notes.push(ActiveNote {
            port: note.port,
            channel: note.channel,
            key: note.key,
            id,
            state: State::Starting,
            since: self.offsets,
            next: NONE,
        });
        let key = index(self.link(self.notes.len() - 1));
        let place = self.ids.partition_point(|&other| other < (id.get(), key));
        self.ids.insert(place, (id.get(), key));
        Note {
            id: Some(id),
            ..note
        }
    }

    /// The block stops every playing note on `port`, `channel` and `key`, those with `id` when one
    /// is given.
    fn choke(&mut self, port: u16, channel: u16, key: NoteNumber, id: Option<NoteId>) {
        let key = self.key_at(port, channel, key);
        while let Some(at) = self.oldest(key, id) {
            self.stop_at(at);
        }
    }

    /// The block stops the playing note at `at`.
    fn stop_at(&mut self, at: usize) {
        let note = self.notes[at];
        self.notes[at].state = match note.state {
            State::Starting => State::Gone,
            _ => State::Stopping,
        };
        let key = index(self.key_at(note.port, note.channel, note.key));
        if let Ok(place) = self.ids.binary_search(&(note.id.get(), key)) {
            self.ids.remove(place);
        }
    }

    /// An id no playing note has. Ids given here count down, so one above every id a note came
    /// with is free without a look.
    fn unused_id(&mut self) -> NoteId {
        loop {
            let id = NoteId::new(self.next_id).expect("the counter is never negative");
            self.next_id = match self.next_id {
                0 => {
                    self.has_wrapped = true;
                    i32::MAX
                }
                n => n - 1,
            };
            let is_above_all = !self.has_wrapped && id.get() > self.highest_named;
            let from = self.ids.partition_point(|&(other, _)| other < id.get());
            if is_above_all
                || self
                    .ids
                    .get(from)
                    .is_none_or(|&(other, _)| other != id.get())
            {
                return id;
            }
        }
    }

    /// The block ran: what it stopped is gone, and what it started sounds.
    pub(crate) fn commit(&mut self) {
        self.notes
            .retain(|n| !matches!(n.state, State::Stopping | State::Reset | State::Gone));
        for note in &mut self.notes {
            note.state = State::Sounding;
        }
    }

    /// The block did not run: the table is as it was before it.
    pub(crate) fn roll_back(&mut self) {
        self.notes
            .retain(|n| !matches!(n.state, State::Starting | State::Gone));
        for note in &mut self.notes {
            if note.state == State::Stopping {
                note.state = State::Sounding;
            }
        }
    }

    /// Every sounding note is owed a note-off.
    pub(crate) fn reset(&mut self) {
        self.notes.retain(|n| n.state != State::Gone);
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
        /// All notes off.
        Mode,
    }

    const ALPHABET: [Pushed; 8] = [
        Pushed::On(40),
        Pushed::Off(40),
        Pushed::On(41),
        Pushed::Off(41),
        Pushed::Controller(1),
        Pushed::Controller(64),
        Pushed::Choke(40),
        Pushed::Mode,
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
            Pushed::Mode => return event(Pushed::Controller(123), value),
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
                Pushed::Controller(_) | Pushed::Mode => {}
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
        // Nothing passes a mode message, and it passes nothing.
        let kind = |t: &Timed<BlockEvent>| match t.value {
            BlockEvent::Note(note) => (u8::from(note.on), note.key.get()),
            BlockEvent::Choke { key, .. } => (2, key.get()),
            _ => (3, controllers(std::slice::from_ref(t))[0].0),
        };
        for (at, _) in pushed
            .iter()
            .enumerate()
            .filter(|(_, p)| **p == Pushed::Mode)
        {
            let value = u8::try_from(at + 1).expect("short");
            assert_eq!(value_at(value), at, "{}", told());
            let mut before_it: Vec<_> = out[..at].iter().map(kind).collect();
            let mut pushed_before: Vec<_> = events[..at].iter().map(kind).collect();
            before_it.sort_unstable();
            pushed_before.sort_unstable();
            assert_eq!(before_it, pushed_before, "{}", told());
        }
        let place = |on: bool, k: u8, which: usize| {
            out.iter()
                .enumerate()
                .filter(|(_, t)| {
                    matches!(t.value, BlockEvent::Note(n) if n.on == on && n.key.get() == k)
                })
                .nth(which)
                .map(|(at, _)| at)
        };
        let count =
            |upto: usize, wanted: Pushed| pushed[..upto].iter().filter(|&&p| p == wanted).count();
        let mut sounded_before = before.to_vec();
        for (at, &p) in pushed.iter().enumerate() {
            match p {
                // A key struck again is released first, as far as no mode message stands.
                Pushed::Off(k) => {
                    if let Some(i) = sounded_before.iter().position(|&h| h == k) {
                        sounded_before.remove(i);
                        let wall = pushed[..at].iter().rposition(|&p| p == Pushed::Mode);
                        let struck = count(wall.unwrap_or(0), Pushed::On(k));
                        let released = place(false, k, count(at, p)).expect("the off");
                        let again = place(true, k, struck);
                        assert!(again.is_none_or(|on| released < on), "{}", told());
                    }
                }
                // A note starts with the controllers pushed after it with no note-off between.
                Pushed::On(k) => {
                    let started = place(true, k, count(at, p)).expect("the on");
                    for (later, &p) in pushed.iter().enumerate().skip(at + 1) {
                        match p {
                            Pushed::Off(_) | Pushed::Choke(_) | Pushed::Mode => break,
                            Pushed::Controller(_) => {
                                let value = u8::try_from(later + 1).expect("short");
                                assert!(value_at(value) < started, "{}", told());
                            }
                            Pushed::On(_) => {}
                        }
                    }
                }
                Pushed::Controller(_) | Pushed::Mode => {}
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

    /// The frames that cost the most are gone through in steps that grow with their events.
    #[test]
    fn a_frame_costs_as_its_events() {
        const NOTES: usize = 256;
        fn note(on: bool, k: u8, id: Option<usize>) -> Timed<BlockEvent> {
            let mut timed = event(if on { Pushed::On(k) } else { Pushed::Off(k) }, 0);
            if let BlockEvent::Note(note) = &mut timed.value {
                note.id = id.and_then(|id| NoteId::new(i32::try_from(id).ok()?));
            }
            timed
        }
        fn pressure(k: u8, id: Option<usize>) -> Timed<BlockEvent> {
            let value = BlockEvent::Expression {
                port: 0,
                channel: 0,
                key: key(k),
                id: id.and_then(|id| NoteId::new(i32::try_from(id).ok()?)),
                expression: Expression::Brightness(tutti_units::Normalized::clamped(0.0)),
            };
            Timed::new(Samples::ZERO, value)
        }
        let cc = || event(Pushed::Controller(1), 1);
        for n in [512, 2048] {
            let half = n / 2;
            let blocks: [(&str, Vec<Timed<BlockEvent>>); 9] = [
                (
                    "silent expressions",
                    (0..n).map(|_| pressure(60, None)).collect(),
                ),
                (
                    "expressions waiting for one note-on",
                    (1..n)
                        .map(|_| pressure(60, None))
                        .chain([note(true, 60, None)])
                        .collect(),
                ),
                (
                    "expressions waiting over other note-ons",
                    (0..half)
                        .map(|_| pressure(60, None))
                        .chain((1..half).map(|_| note(true, 61, None)))
                        .chain([note(true, 60, None)])
                        .collect(),
                ),
                (
                    "expressions of ids and their note-ons, backwards",
                    (0..half)
                        .map(|i| pressure(60, Some(i)))
                        .chain((0..half).rev().map(|i| note(true, 60, Some(i))))
                        .collect(),
                ),
                (
                    "expressions of one id and many note-ons of it",
                    (0..half)
                        .map(|_| pressure(60, Some(7)))
                        .chain((0..half).map(|_| note(true, 60, Some(7))))
                        .collect(),
                ),
                (
                    "note-offs of nothing",
                    (0..n).map(|_| note(false, 60, None)).collect(),
                ),
                (
                    "note-ons then controllers",
                    (0..half)
                        .map(|_| note(true, 60, None))
                        .chain((0..half).map(|_| cc()))
                        .collect(),
                ),
                (
                    "note-ons then note-offs",
                    (0..n - NOTES)
                        .map(|_| note(true, 60, None))
                        .chain((0..NOTES).map(|_| note(false, 60, None)))
                        .collect(),
                ),
                (
                    "on and off in turn",
                    (0..half)
                        .flat_map(|_| [note(true, 60, None), note(false, 60, None)])
                        .collect(),
                ),
            ];
            for (name, block) in blocks {
                let mut table = NoteTable::new(NOTES, n);
                let mut out = Vec::with_capacity(n + NOTES);
                let sounding: Vec<_> = (0..NOTES).map(|_| note(true, 62, None)).collect();
                table.resolve(&sounding[..NOTES / 2], &mut out);
                table.commit();
                table.steps = 0;
                table.resolve(&block, &mut out);
                assert_eq!(out.len(), block.len(), "{name}");
                let most = u64::try_from(3 * block.len() + 2 * NOTES).expect("small");
                assert!(table.steps <= most, "{name}, {n}: {} steps", table.steps);
            }
        }
    }
}
