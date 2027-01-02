//! The pedals a processor has put down, which it lifts when it ends the notes: a note that a held
//! pedal sustains goes on after its note-off.

use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_types::Event;

/// Sustain, sostenuto and soft.
const CONTROLLERS: [u8; 3] = [64, 66, 67];
const CHANNELS: u16 = 16;

/// A bit for each pedal of each channel of one port.
#[derive(Debug, Clone, Copy, Default)]
struct Port {
    /// Down as of the last block that ran.
    held: u64,
    /// Put down, and let up, by what is pushed for the next block.
    down: u64,
    up: u64,
    /// To be lifted by a block, and those the next one lifts.
    lifting: u64,
    lifted: u64,
}

pub(crate) struct Pedals(Box<[Port]>);

/// One pedal of one channel of one port.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pedal {
    pub(crate) port: u16,
    pub(crate) channel: u16,
    pub(crate) controller: u8,
}

impl Pedal {
    /// The message that lets it up.
    pub(crate) fn up(self) -> Option<Message> {
        Some(Message::ControlChange {
            controller: ControllerNumber::new(self.controller)?,
            value: U7::new(0)?,
        })
    }
}

impl Pedals {
    pub(crate) fn new(ports: usize) -> Pedals {
        Pedals(vec![Port::default(); ports].into_boxed_slice())
    }

    /// Takes note of an event that the next block has taken.
    pub(crate) fn push(&mut self, event: &Event<'_>) {
        let Event::Midi {
            port,
            channel,
            message: Message::ControlChange { controller, value },
        } = *event
        else {
            return;
        };
        let pedal = CONTROLLERS.iter().position(|&c| c == controller.get());
        let (Some(port), Some(pedal)) = (self.0.get_mut(usize::from(port)), pedal) else {
            return;
        };
        if channel >= CHANNELS {
            return;
        }
        let bit = 1 << (pedal * usize::from(CHANNELS) + usize::from(channel));
        // A pedal part of the way down sustains too, in instruments that know of it.
        if value.get() > 0 {
            port.down |= bit;
            port.up &= !bit;
        } else {
            port.up |= bit;
            port.down &= !bit;
        }
    }

    /// Every pedal that is down is to be lifted by the next block.
    pub(crate) fn lift(&mut self) {
        for port in &mut self.0 {
            port.lifting |= port.held;
        }
    }

    /// Gives `take` each pedal to lift at the start of this block, until it answers that it has no
    /// room: the rest go with a later block.
    pub(crate) fn begin(&mut self, mut take: impl FnMut(Pedal) -> bool) {
        for (number, port) in (0u16..).zip(&mut self.0) {
            let mut left = port.lifting;
            while left != 0 {
                let at = left.trailing_zeros();
                let pedal = Pedal {
                    port: number,
                    channel: (at % u32::from(CHANNELS)) as u16,
                    controller: CONTROLLERS[(at / u32::from(CHANNELS)) as usize],
                };
                if !take(pedal) {
                    return;
                }
                port.lifted |= 1 << at;
                left &= left - 1;
            }
        }
    }

    /// Ends the block. One that did not run may have reached the plugin in part, so what it put
    /// down counts as down.
    pub(crate) fn end(&mut self, ran: bool) {
        for port in &mut self.0 {
            if ran {
                port.held = port.held & !port.lifted & !port.up | port.down;
                port.lifting &= !port.lifted;
            } else {
                port.held |= port.down;
            }
        }
        self.clear();
    }

    /// Forgets what was pushed for the next block.
    pub(crate) fn clear(&mut self) {
        for port in &mut self.0 {
            (port.down, port.up, port.lifted) = (0, 0, 0);
        }
    }
}
