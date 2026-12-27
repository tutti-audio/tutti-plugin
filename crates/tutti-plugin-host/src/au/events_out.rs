//! The packets an Audio Unit sent, as the app's events.

use tutti_au::OutEvents;
use tutti_au::tutti_events::Timed;
use tutti_au::tutti_ump::assembler::Step;
use tutti_au::tutti_ump::function_block::GroupsSpanned;
use tutti_au::tutti_ump::sysex7::Assembler;
use tutti_midi_receiver::ChannelSettings;
use tutti_midi1::data_format::system_exclusive;
use tutti_plugin_types::{Event, OutEvent, Output};
use tutti_plugin_ump::Converter;
use tutti_units::{Losses, Semitones};

/// What is remembered of one MIDI output between packets.
struct Cable {
    notes: Converter,
    sysex: Assembler<Box<[u8]>>,
}

pub(crate) struct Receiver {
    cables: Box<[Cable]>,
    /// One System Exclusive message with the bytes around it. Never longer than it was made.
    message: Vec<u8>,
    /// The most bytes of the messages of one block.
    most_sysex: usize,
    /// The messages that did not fit in it.
    refused: Losses,
    /// What the unit's list and the assemblers had lost when the last block was read.
    lost: Losses,
}

impl Receiver {
    /// Room for `sysex_bytes` of messages in a block, from any of `cables` outputs.
    pub(crate) fn new(cables: usize, sysex_bytes: usize) -> Receiver {
        // How far a full pitch bend of one note moves it until the unit says otherwise.
        const BEND_RANGE: Semitones = ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity();
        let cable = |_| Cable {
            notes: Converter::new(GroupsSpanned::MIN, BEND_RANGE),
            sysex: Assembler::with_single_message(vec![0; sysex_bytes].into_boxed_slice()),
        };
        Receiver {
            cables: (0..cables).map(cable).collect(),
            message: Vec::with_capacity(sysex_bytes.saturating_add(2)),
            most_sysex: sysex_bytes,
            refused: Losses::ZERO,
            lost: Losses::ZERO,
        }
    }

    /// What was lost since the activation, for lack of room or in messages that broke off.
    pub(crate) fn losses(&self) -> Losses {
        self.lost + self.refused
    }

    /// Hands the app the events of a block. What has no event, or no room, is counted.
    pub(crate) fn take(&mut self, sent: &OutEvents, output: &mut Output) {
        let mut sysex_room = self.most_sysex;
        for timed in &sent.events() {
            let port = u16::from(timed.value.cable);
            let Some(cable) = self.cables.get_mut(usize::from(timed.value.cable)) else {
                output.add_lost(Losses::lost(1));
                continue;
            };
            match cable.sysex.push(timed.value.packet) {
                Step::Consumed => {}
                Step::Complete(payload) => {
                    // The payload is no longer than the assembler's room, which this has and two more.
                    self.message.clear();
                    self.message.extend(system_exclusive(payload.bytes()));
                    let data = &self.message;
                    let Some(room) = sysex_room.checked_sub(data.len()) else {
                        self.refused += Losses::refused(1);
                        continue;
                    };
                    sysex_room = room;
                    output.push_event(Timed::new(timed.offset, OutEvent::SysEx { port, data }));
                }
                Step::Ignored => {
                    let events = cable.notes.convert(port, timed.value.packet);
                    if events.len() == 0 {
                        output.add_lost(Losses::lost(1));
                    }
                    for event in events.filter_map(out_event) {
                        output.push_event(Timed::new(timed.offset, event));
                    }
                }
            }
        }
        self.lost = self
            .cables
            .iter()
            .fold(sent.losses(), |lost, cable| lost + cable.sysex.losses());
    }
}

/// `event` as one a plugin sent. The conversion makes no choke, the one that has no such form.
fn out_event(event: Event<'_>) -> Option<OutEvent<'_>> {
    Some(match event {
        Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => OutEvent::NoteOn {
            port,
            channel,
            key,
            velocity,
            id: id.map(Into::into),
        },
        Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => OutEvent::NoteOff {
            port,
            channel,
            key,
            velocity,
            id: id.map(Into::into),
        },
        Event::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => OutEvent::NoteExpression {
            port,
            channel: Some(channel),
            key: Some(key),
            id: id.map(Into::into),
            expression,
        },
        Event::Midi {
            port,
            channel,
            message,
        } => OutEvent::Midi {
            port,
            channel,
            message,
        },
        Event::SysEx { port, data } => OutEvent::SysEx { port, data },
        _ => return None,
    })
}
