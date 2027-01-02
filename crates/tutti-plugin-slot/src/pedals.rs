//! The pedals the plugin may have down: put down by a push, and up again only once a block that
//! lets them up has reached the plugin. A processor lifts those it pushed itself when it ends the
//! notes, but one of a new activation has pushed none, and the plugin may still have them.

use tutti_events::Timed;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_types::Event;
use tutti_units::Samples;

/// Sustain, sostenuto and soft.
const CONTROLLERS: [u8; 3] = [64, 66, 67];
const CHANNELS: usize = 16;
/// The note ports whose pedals are known.
const PORTS: usize = 16;

/// A bit for each pedal of each channel of each port.
#[derive(Debug, Default)]
pub(crate) struct Pedals([u64; PORTS]);

impl Pedals {
    /// Takes note of an event that is on its way to the plugin, which may yet not get it: a
    /// pedal put down counts from now, one let up does not.
    pub(crate) fn push_down(&mut self, event: &Event<'_>) {
        if let Event::Midi {
            message: Message::ControlChange { value, .. },
            ..
        } = event
            && value.get() > 0
        {
            self.push(event);
        }
    }

    /// Takes note of an event the plugin was given.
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
        let channel = usize::from(channel);
        if channel >= CHANNELS {
            return;
        }
        let bit = 1 << (pedal * CHANNELS + channel);
        if value.get() > 0 {
            *port |= bit;
        } else {
            *port &= !bit;
        }
    }

    /// A pedal-up, at the start of a block, for each that is noted as down. They stay noted until
    /// a block with these has reached the plugin.
    pub(crate) fn lifts(&self) -> impl Iterator<Item = Timed<Event<'static>>> + '_ {
        (0u16..).zip(&self.0).flat_map(|(port, &down)| {
            (0..CONTROLLERS.len() * CHANNELS)
                .filter(move |bit| down & (1 << bit) != 0)
                .filter_map(move |bit| {
                    let message = Message::ControlChange {
                        controller: ControllerNumber::new(CONTROLLERS[bit / CHANNELS])?,
                        value: U7::new(0)?,
                    };
                    let event = Event::Midi {
                        port,
                        channel: u16::try_from(bit % CHANNELS).ok()?,
                        message,
                    };
                    Some(Timed::new(Samples::ZERO, event))
                })
        })
    }

    pub(crate) fn clear(&mut self) {
        *self = Pedals::default();
    }
}
