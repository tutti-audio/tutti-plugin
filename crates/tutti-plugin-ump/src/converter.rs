//! The way in: a packet to the events a plugin is given.

use tutti_midi1::Message as Midi1Message;
use tutti_midi1::channel_voice::{Message as Midi1, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::data_format::parse_exact;
use tutti_midi1::parameter_number::Rpn;
use tutti_plugin_types::{Event, Expression, NoteId};
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_ump::per_note::{self, NoteControl, NoteEvent, PerNoteState};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::translation::{Translation, is_ignored_by_midi2_receivers};
use tutti_ump::{Address, Message, Ump};
use tutti_units::{Losses, Normalized, RoundFrom, Semitones, Velocity};

use crate::expression;

/// The most events [`Converter::convert`] returns for one packet: a Note Off for each note of each key of a channel,
/// or a pressure or tuning for each, and the Control Change that caused it.
pub const MAX_EVENTS: usize = per_note::MAX_EVENTS + 1;

const CHANNELS: usize = 16;
const KEYS: usize = 128;

/// The velocity of a `NoteOff` that a Channel Mode message causes: it has none of its own.
const MODE_RELEASE: f64 = 0.5;

/// What became no event, each cumulative.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Counts {
    /// Packets that are no channel voice message: System, SysEx, Utility, Stream, Flex Data, SysEx8 and Mixed Data,
    /// and packets that decode to no message.
    pub not_channel_voice: Losses,
    /// Channel voice messages of a Group past the converter's.
    pub group: Losses,
    /// Controllers that are no expression and no MIDI 1.0 message: the other per-note controllers, the relative
    /// controllers but RPN 0/7, and the Control Changes a MIDI 2.0 receiver ignores.
    pub controllers: Losses,
    /// Attributes that are not Pitch 7.9 on a Note On, and any attribute on a Note Off. The note still goes.
    pub attributes: Losses,
    /// Tunings more than 120 semitones from the note's key.
    pub tunings: Losses,
    /// What the per-note state pushed out, such as a note past what a key keeps
    /// ([`PerNoteState::losses`]).
    pub notes_evicted: Losses,
}

/// Turns packets into the events a plugin is given. One per plugin instance: it remembers the notes that sound and the
/// per-note values of each key.
#[derive(Debug)]
pub struct Converter {
    groups: GroupsSpanned,
    notes: PerNoteState<NoteId>,
    next_id: i32,
    out: Out,
    counts: Counts,
}

impl Converter {
    /// A converter for the first `groups` Groups. `bend_range` is each channel's per-note pitch bend sensitivity
    /// until an RPN 0/7 sets it (M2-104 section 7.4.13 gives no default). Allocates, a few hundred KiB a Group;
    /// nothing else does.
    #[must_use]
    pub fn new(groups: GroupsSpanned, bend_range: Semitones) -> Converter {
        Converter {
            groups,
            notes: PerNoteState::new(groups, bend_range),
            next_id: 0,
            out: Out {
                events: Vec::with_capacity(MAX_EVENTS),
                sent: vec![0; usize::from(groups.get()) * CHANNELS * KEYS],
                tunings: Losses::ZERO,
            },
            counts: Counts::default(),
        }
    }

    /// The events `ump` means for the plugin's event port `port`, in the order the plugin is to be given them, all at
    /// the packet's time. The slice is valid until the next call.
    pub fn convert(&mut self, port: u16, ump: Ump) -> &[Event<'static>] {
        self.out.events.clear();
        match ump.decode() {
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                if self.takes(address) {
                    self.voice(port, address, voice);
                }
            }
            Ok(message @ Message::Midi1ChannelVoice(address, midi1)) => {
                if self.takes(address) {
                    match message.channel_voice() {
                        Some((_, voice)) => self.voice(port, address, voice),
                        None => self.out.midi(port, address, midi1),
                    }
                }
            }
            _ => self.counts.not_channel_voice += Losses::refused(1),
        }
        &self.out.events
    }

    /// Forgets every note and per-note value, and each channel's sensitivity is the one [`new`](Self::new) was given.
    /// The ids and the counts go on. No event is written: the plugin's sounding notes are the host's to stop.
    pub fn clear(&mut self) {
        self.notes.clear();
        self.out.events.clear();
        self.out.sent.fill(0);
    }

    /// What became no event.
    #[must_use]
    pub fn counts(&self) -> Counts {
        Counts {
            tunings: self.out.tunings,
            notes_evicted: self.notes.losses(),
            ..self.counts
        }
    }

    /// Whether the address's Group is one of the converter's; one that is not is counted.
    fn takes(&mut self, address: Address) -> bool {
        let takes = address.group.index() < usize::from(self.groups.get());
        if !takes {
            self.counts.group += Losses::refused(1);
        }
        takes
    }

    fn voice(&mut self, port: u16, address: Address, voice: ChannelVoice) {
        match voice {
            ChannelVoice::NoteOn {
                note,
                velocity,
                attribute,
            } => {
                if !matches!(
                    attribute,
                    Attribute::NoAttributeData | Attribute::Pitch7_9(_)
                ) {
                    self.counts.attributes += Losses::refused(1);
                }
                let id = self.next_id();
                self.out.events.push(Event::NoteOn {
                    port,
                    channel: channel(address),
                    key: note,
                    velocity: Velocity::round_from(velocity),
                    id: Some(id),
                });
                for &event in self.notes.start(address, note, attribute, id) {
                    self.out.per_note(port, address, note, event);
                }
            }
            ChannelVoice::NoteOff {
                note,
                velocity,
                attribute,
            } => {
                if attribute != Attribute::NoAttributeData {
                    self.counts.attributes += Losses::refused(1);
                }
                let id = self.notes.note_off(address, note);
                self.out.events.push(Event::NoteOff {
                    port,
                    channel: channel(address),
                    key: note,
                    velocity: Velocity::round_from(velocity),
                    id,
                });
            }
            ChannelVoice::PolyPressure { note, .. }
            | ChannelVoice::PerNotePitchBend { note, .. } => {
                self.step(port, address, note, voice);
            }
            ChannelVoice::PerNoteManagement { note, management } => {
                self.step(port, address, note, voice);
                if management.resets() {
                    self.out.sent[slot(address, note)] = 0;
                }
            }
            ChannelVoice::RegisteredPerNoteController {
                note,
                controller: MaybeReserved::Value(controller),
                ..
            } if is_expression(controller) => self.step(port, address, note, voice),
            ChannelVoice::RegisteredPerNoteController { .. }
            | ChannelVoice::AssignablePerNoteController { .. } => {
                self.counts.controllers += Losses::refused(1);
            }
            ChannelVoice::RegisteredController { controller, .. }
            | ChannelVoice::RelativeRegisteredController { controller, .. }
                if controller == Rpn::SENSITIVITY_OF_PER_NOTE_PITCH_BEND =>
            {
                // The events of a sensitivity each name their note's key; the message has none.
                for &event in self.notes.step(address, voice) {
                    if let NoteEvent::Control { note, .. } = event {
                        self.out.per_note(port, address, note, event);
                    }
                }
            }
            ChannelVoice::RelativeRegisteredController { .. }
            | ChannelVoice::RelativeAssignableController { .. } => {
                self.counts.controllers += Losses::refused(1);
            }
            ChannelVoice::ControlChange { controller, .. } => {
                if is_ignored_by_midi2_receivers(controller) {
                    self.counts.controllers += Losses::refused(1);
                } else {
                    self.out.down(port, address, voice);
                    self.channel_mode(port, address, controller);
                }
            }
            ChannelVoice::RegisteredController { .. }
            | ChannelVoice::AssignableController { .. }
            | ChannelVoice::ProgramChange { .. }
            | ChannelVoice::ChannelPressure(_)
            | ChannelVoice::PitchBend(_) => self.out.down(port, address, voice),
        }
    }

    /// Gives the per-note state a message of `note` and writes what it means.
    fn step(&mut self, port: u16, address: Address, note: NoteNumber, voice: ChannelVoice) {
        for &event in self.notes.step(address, voice) {
            self.out.per_note(port, address, note, event);
        }
    }

    /// What a Control Change does to the notes, past being passed on.
    fn channel_mode(&mut self, port: u16, address: Address, controller: ControllerNumber) {
        if controller == ControllerNumber::RESET_ALL_CONTROLLERS {
            for &event in self.notes.reset_pressure(address) {
                if let NoteEvent::Control { note, .. } = event {
                    self.out.per_note(port, address, note, event);
                }
            }
        } else if controller == ControllerNumber::ALL_SOUND_OFF
            || controller.get() >= ControllerNumber::ALL_NOTES_OFF.get()
        {
            for key in (0..=u8::MAX).map_while(NoteNumber::new) {
                while let Some(id) = self.notes.note_off(address, key) {
                    self.out.events.push(Event::NoteOff {
                        port,
                        channel: channel(address),
                        key,
                        velocity: Velocity::clamped(MODE_RELEASE),
                        id: Some(id),
                    });
                }
            }
        }
    }

    /// The next id, from 0 up and round again.
    fn next_id(&mut self) -> NoteId {
        let id = NoteId::new(self.next_id).expect("the counter is never negative");
        self.next_id = self.next_id.checked_add(1).unwrap_or(0);
        id
    }
}

/// Whether a Registered Per-Note Controller reaches a plugin: #3, the pitch, or one that is an expression.
fn is_expression(controller: RegisteredPerNoteController) -> bool {
    controller == RegisteredPerNoteController::Pitch7_25
        || expression::registered(controller, ControlValue::MIN).is_some()
}

fn channel(address: Address) -> u16 {
    u16::from(address.channel.get())
}

/// The place of a key among those of every Group and channel.
fn slot(address: Address, note: NoteNumber) -> usize {
    (address.group.index() * CHANNELS + address.channel.index()) * KEYS + usize::from(note.get())
}

/// The events of one packet, and what writing them keeps.
#[derive(Debug)]
struct Out {
    /// Its room is [`MAX_EVENTS`], which no packet passes.
    events: Vec<Event<'static>>,
    /// The kinds of expression sent for each key since its last Per-Note Management Reset.
    sent: Vec<u8>,
    tunings: Losses,
}

impl Out {
    /// What the per-note state says of a note of `key`.
    fn per_note(&mut self, port: u16, address: Address, key: NoteNumber, event: NoteEvent<NoteId>) {
        match event {
            // The `NoteOn` is written from the message, which has the velocity.
            NoteEvent::Started { .. } => {}
            NoteEvent::Control { id, control, .. } => {
                let expression = match control {
                    NoteControl::Pitch(pitch) => {
                        let tuning = expression::tuning(key, pitch);
                        if tuning.is_none() {
                            self.tunings += Losses::refused(1);
                        }
                        tuning
                    }
                    NoteControl::Pressure(value) => {
                        Some(Expression::Pressure(Normalized::round_from(value)))
                    }
                    NoteControl::Registered(controller, value) => {
                        expression::registered(controller, value)
                    }
                    // The state is given none.
                    NoteControl::Assignable(..) => None,
                };
                if let Some(expression) = expression {
                    self.sent[slot(address, key)] |= expression::kind(&expression);
                    self.expression(port, address, key, id, expression);
                }
            }
            NoteEvent::Reset { id } => {
                for neutral in expression::neutrals(self.sent[slot(address, key)]) {
                    self.expression(port, address, key, id, neutral);
                }
            }
        }
    }

    fn expression(
        &mut self,
        port: u16,
        address: Address,
        key: NoteNumber,
        id: NoteId,
        expression: Expression,
    ) {
        self.events.push(Event::NoteExpression {
            port,
            channel: channel(address),
            key,
            id: Some(id),
            expression,
        });
    }

    /// The MIDI 1.0 messages `voice` translates to (M2-104 Appendix D.2). Every message given here has some.
    fn down(&mut self, port: u16, address: Address, voice: ChannelVoice) {
        let message = Message::midi2(address, voice);
        for bytes in message.to_midi1(Translation::Default).into_iter().flatten() {
            if let Some(Midi1Message::ChannelVoice(_, message)) = parse_exact(bytes.as_slice()) {
                self.midi(port, address, message);
            }
        }
    }

    fn midi(&mut self, port: u16, address: Address, message: Midi1) {
        self.events.push(Event::Midi {
            port,
            channel: channel(address),
            message,
        });
    }
}
