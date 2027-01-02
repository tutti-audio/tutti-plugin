//! The events pushed for blocks that were not played, which go first in the next one.

use tutti_events::Timed;
use tutti_plugin_types::{Capacity, Event, MAX_SYSEX_BYTES, PushError, PushErrorKind};
use tutti_units::Samples;

use crate::processor::Epoch;

enum Stored {
    Event(Event<'static>),
    /// The bytes are at `start..start + len` of [`Kept::bytes`].
    SysEx {
        port: u16,
        start: usize,
        len: usize,
    },
}

/// Allocated with its processor. Nothing here allocates after that.
pub(crate) struct Kept {
    events: Vec<Stored>,
    bytes: Vec<u8>,
    most: usize,
    /// The places for Note Offs beyond `most`.
    reserved: usize,
    /// The notes epoch the events are for.
    epoch: Epoch,
}

impl Kept {
    pub(crate) fn new(capacity: Capacity, epoch: Epoch) -> Kept {
        let size = |n: std::num::NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let (most, reserved) = (size(capacity.events), size(capacity.notes));
        // A block takes more than `most` events when some go as parameter changes, as MIDI
        // controllers do in VST 3.
        let changes = size(capacity.param_changes);
        Kept {
            events: Vec::with_capacity(most.saturating_add(reserved).saturating_add(changes)),
            bytes: Vec::with_capacity(MAX_SYSEX_BYTES),
            most,
            reserved,
            epoch,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.events.len()
    }

    pub(crate) fn clear(&mut self) {
        self.events.clear();
        self.bytes.clear();
    }

    /// Forgets all but the first `len`.
    pub(crate) fn truncate(&mut self, len: usize) {
        if let Some(Stored::SysEx { start, .. }) = self
            .events
            .get(len..)
            .and_then(|gone| gone.iter().find(|e| matches!(e, Stored::SysEx { .. })))
        {
            self.bytes.truncate(*start);
        }
        self.events.truncate(len);
    }

    /// Drops what was kept for notes that are over since: another instance, a restart, a reset.
    pub(crate) fn follow(&mut self, epoch: Epoch) {
        if std::mem::replace(&mut self.epoch, epoch) != epoch {
            self.clear();
        }
    }

    /// Keeps an event no block has taken, with the room a block has for events.
    pub(crate) fn push<'e>(
        &mut self,
        event: Timed<Event<'e>>,
    ) -> Result<(), PushError<Timed<Event<'e>>>> {
        let reserved = match event.value {
            Event::NoteOff { .. } => self.reserved,
            _ => 0,
        };
        if self.events.len() >= self.most.saturating_add(reserved) {
            return Err(PushError::new(PushErrorKind::Full, event));
        }
        self.record(event)
    }

    /// Keeps an event a block has taken, which has already counted it against its limits.
    pub(crate) fn record<'e>(
        &mut self,
        event: Timed<Event<'e>>,
    ) -> Result<(), PushError<Timed<Event<'e>>>> {
        let full = || PushError::new(PushErrorKind::Full, event);
        if self.events.len() == self.events.capacity() {
            return Err(full());
        }
        let stored = match event.value {
            Event::SysEx { port, data } => {
                if data.len() > MAX_SYSEX_BYTES - self.bytes.len() {
                    return Err(full());
                }
                let start = self.bytes.len();
                self.bytes.extend_from_slice(data);
                Stored::SysEx {
                    port,
                    start,
                    len: data.len(),
                }
            }
            other => match other.without_data() {
                Some(other) => Stored::Event(other),
                None => return Err(PushError::new(PushErrorKind::UnsupportedEvent, event)),
            },
        };
        self.events.push(stored);
        Ok(())
    }

    /// Each, in the order they were pushed, at the first frame.
    pub(crate) fn events(&self) -> impl Iterator<Item = Timed<Event<'_>>> {
        self.events.iter().map(|stored| {
            let event = match *stored {
                Stored::Event(event) => event,
                Stored::SysEx { port, start, len } => Event::SysEx {
                    port,
                    data: &self.bytes[start..start + len],
                },
            };
            Timed::new(Samples::ZERO, event)
        })
    }
}
