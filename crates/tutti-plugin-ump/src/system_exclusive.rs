//! System Exclusive messages put together from their packets.

use tutti_midi1::data_format::system_exclusive;
use tutti_plugin_types::Event;
use tutti_ump::Ump;
use tutti_ump::assembler::Step;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sysex7::Assembler;
use tutti_units::Losses;

/// The bytes a message has around its payload: `0xF0` and `0xF7`.
const FRAMING: usize = 2;

/// What one packet did for the messages being put together.
pub(crate) enum Taken {
    /// Another kind of packet, to convert.
    Other,
    /// Part of a message, with none finished.
    Part,
    /// The last of a message, which [`message`](SystemExclusive::message) now is.
    Message,
}

/// One message of each Group being put together, in room made at construction.
#[derive(Debug)]
pub(crate) struct SystemExclusive {
    assembler: Assembler<Box<[u8]>>,
    /// The last whole message, with its framing. Never longer than it was made.
    message: Vec<u8>,
}

impl SystemExclusive {
    pub(crate) fn new(groups: GroupsSpanned, max_bytes: usize) -> SystemExclusive {
        let max_payload = max_bytes.saturating_sub(FRAMING);
        // With no room for the framing no message fits, an empty one included: the assembler,
        // with no room for any, counts each.
        let simultaneous = if max_bytes < FRAMING {
            0
        } else {
            usize::from(groups.get())
        };
        SystemExclusive {
            assembler: Assembler::boxed(max_payload, simultaneous)
                .expect("room for one message of each Group"),
            message: Vec::with_capacity(max_payload.saturating_add(FRAMING)),
        }
    }

    pub(crate) fn push(&mut self, ump: Ump) -> Taken {
        match self.assembler.push(ump) {
            Step::Ignored => Taken::Other,
            Step::Consumed => Taken::Part,
            Step::Complete(payload) => {
                self.message.clear();
                self.message.extend(system_exclusive(payload.bytes()));
                Taken::Message
            }
        }
    }

    /// The last whole message as an event of `port`.
    pub(crate) fn message(&self, port: u16) -> Event<'_> {
        Event::SysEx {
            port,
            data: &self.message,
        }
    }

    pub(crate) fn losses(&self) -> Losses {
        self.assembler.losses()
    }
}
