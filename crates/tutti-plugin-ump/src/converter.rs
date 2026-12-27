//! The way in: a packet to the events a plugin is given.

use tutti_midi_receiver::{
    MAX_PER_NOTE_EVENTS, NoteControl, NoteEvent, PerNoteCapacity, PerNoteState,
};
use tutti_midi1::Message as Midi1Message;
use tutti_midi1::channel_voice::{Message as Midi1, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::data_format::parse_exact;
use tutti_midi1::parameter_number::Rpn;
use tutti_plugin_types::{Event, Expression, NoteId};
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::translation::{Translation, is_ignored_by_midi2_receivers};
use tutti_ump::{Address, Message, Ump};
use tutti_units::{Losses, Normalized, RoundFrom, Semitones, Velocity};

use crate::expression;

/// The most events [`Converter::convert`] can return for one packet.
///
/// Use it to reserve room for the events of a packet before the audio starts.
pub const MAX_EVENTS: usize = MAX_PER_NOTE_EVENTS + 1;

/// The velocity of a `NoteOff` that a Channel Mode message causes: it has none of its own.
const MODE_RELEASE: f64 = 0.5;

/// How many messages, or parts of them, did not become an event.
///
/// The numbers only go up. You get them from [`Converter::counts`], which has an example.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Counts {
    /// Messages that are not for a channel, such as SysEx and clock messages, and packets that are
    /// not valid.
    pub not_channel_voice: Losses,
    /// Messages of a group that the converter does not cover.
    pub group: Losses,
    /// Controllers that plugins have no event for.
    pub controllers: Losses,
    /// Attributes of a note-on other than a pitch, and all attributes of a note-off. The note
    /// itself is still sent.
    pub attributes: Losses,
    /// Tunings more than 120 semitones from the note's key.
    pub tunings: Losses,
    /// Notes that were forgotten because too many were on the same key, counted as evicted, and
    /// per-note values there was no room for, counted as refused.
    pub notes_evicted: Losses,
}

/// Turns MIDI 2.0 messages into events for a plugin.
///
/// Use one for each plugin, because it remembers which notes are sounding. See the
/// [crate's front page](crate) for what each message becomes.
///
/// # Examples
///
/// Press and release middle C. Both events name the same note:
///
/// ```
/// use tutti_plugin_ump::Converter;
/// use tutti_plugin_ump::tutti_midi1::MidiChannel;
/// use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_ump::tutti_plugin_types::{Event, NoteId};
/// use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
/// use tutti_plugin_ump::tutti_ump::midi2::{ChannelVoice, Velocity};
/// use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
/// use tutti_plugin_ump::tutti_units::Semitones;
///
/// let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
/// let address = Address {
///     group: Group::MIN,
///     channel: MidiChannel::new(0).unwrap(),
/// };
/// let packet = |voice| Ump::from(Message::midi2(address, voice));
/// let middle_c = NoteNumber::new(60).unwrap();
///
/// let on = packet(ChannelVoice::note_on(middle_c, Velocity::MAX));
/// let [Event::NoteOn { id: started, .. }] = converter.convert(0, on) else {
///     panic!("one note-on");
/// };
/// let started = *started;
///
/// let off = packet(ChannelVoice::note_off(middle_c, Velocity::MIN));
/// let [Event::NoteOff { id: stopped, .. }] = converter.convert(0, off) else {
///     panic!("one note-off");
/// };
///
/// // The first note's id is 0.
/// assert_eq!(started, NoteId::new(0));
/// assert_eq!(*stopped, started);
/// ```
#[derive(Debug)]
pub struct Converter {
    groups: GroupsSpanned,
    notes: PerNoteState<NoteId>,
    next_id: i32,
    out: Out,
    counts: Counts,
}

impl Converter {
    /// Creates a converter for the first `groups` MIDI groups.
    ///
    /// A *group* is one of the 16 sets of 16 channels of a MIDI 2.0 connection.
    ///
    /// `bend_range` is how far a full per-note pitch bend moves a note, until the MIDI device sets
    /// it. The specification has no default for this.
    ///
    /// This allocates a few hundred KiB for each group. Nothing else here allocates, so you can
    /// convert on the audio thread.
    ///
    /// See [`Converter`] for an example.
    #[must_use]
    pub fn new(groups: GroupsSpanned, bend_range: Semitones) -> Converter {
        Converter {
            groups,
            notes: PerNoteState::new(groups, bend_range, PerNoteCapacity::DEFAULT),
            next_id: 0,
            out: Out {
                events: Vec::with_capacity(MAX_EVENTS),
                tunings: Losses::ZERO,
            },
            counts: Counts::default(),
        }
    }

    /// Converts one packet into events for the plugin's event port `port`.
    ///
    /// Send the events in this order, all at the time of the packet. There can be none, or
    /// several.
    ///
    /// The port is the plugin's, not MIDI's: see
    /// [which port to use](crate#which-port-to-use). See [`Converter`] for an example.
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

    /// Forgets all notes, all per-note values and the bend ranges the MIDI device set.
    ///
    /// Use it after you have reset the plugin. It does not return note-offs for notes that are
    /// sounding. Note ids and counts go on.
    ///
    /// # Examples
    ///
    /// After a `clear`, a note-off no longer knows its note:
    ///
    /// ```
    /// use tutti_plugin_ump::Converter;
    /// use tutti_plugin_ump::tutti_midi1::MidiChannel;
    /// use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
    /// use tutti_plugin_ump::tutti_plugin_types::Event;
    /// use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
    /// use tutti_plugin_ump::tutti_ump::midi2::{ChannelVoice, Velocity};
    /// use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
    /// use tutti_plugin_ump::tutti_units::Semitones;
    ///
    /// let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
    /// let address = Address {
    ///     group: Group::MIN,
    ///     channel: MidiChannel::new(0).unwrap(),
    /// };
    /// let packet = |voice| Ump::from(Message::midi2(address, voice));
    /// let middle_c = NoteNumber::new(60).unwrap();
    ///
    /// converter.convert(0, packet(ChannelVoice::note_on(middle_c, Velocity::MAX)));
    /// converter.clear();
    ///
    /// let off = packet(ChannelVoice::note_off(middle_c, Velocity::MIN));
    /// assert!(matches!(converter.convert(0, off), [Event::NoteOff { id: None, .. }]));
    /// ```
    pub fn clear(&mut self) {
        self.notes.clear();
        self.out.events.clear();
    }

    /// Returns how many messages did not become an event.
    ///
    /// # Examples
    ///
    /// A converter of one group refuses a message of the second:
    ///
    /// ```
    /// use tutti_plugin_ump::Converter;
    /// use tutti_plugin_ump::tutti_midi1::MidiChannel;
    /// use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
    /// use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
    /// use tutti_plugin_ump::tutti_ump::midi2::{ChannelVoice, Velocity};
    /// use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
    /// use tutti_plugin_ump::tutti_units::{Losses, Semitones};
    ///
    /// let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
    /// let address = Address {
    ///     group: Group::new(1).unwrap(),
    ///     channel: MidiChannel::new(0).unwrap(),
    /// };
    /// let note = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::MAX);
    ///
    /// let events = converter.convert(0, Ump::from(Message::midi2(address, note)));
    ///
    /// assert!(events.is_empty());
    /// assert_eq!(converter.counts().group, Losses::refused(1));
    /// ```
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
                let id = self.notes.receive_note_off(address, note);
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
            ChannelVoice::PerNoteManagement { note, .. } => {
                let from = self.out.events.len();
                self.step(port, address, note, voice);
                // What a reset takes back, note by note, in the order of the expressions.
                let notes = self.out.events[from..].chunk_by_mut(|a, b| note_id(a) == note_id(b));
                for told in notes {
                    told.sort_unstable_by_key(rank);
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
                for &event in self.notes.receive(address, voice) {
                    if let NoteEvent::Control { note, .. } | NoteEvent::Cleared { note, .. } = event
                    {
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
        for &event in self.notes.receive(address, voice) {
            self.out.per_note(port, address, note, event);
        }
    }

    /// What a Control Change does to the notes, past being passed on.
    fn channel_mode(&mut self, port: u16, address: Address, controller: ControllerNumber) {
        if controller == ControllerNumber::RESET_ALL_CONTROLLERS {
            for &event in self.notes.reset_pressure(address) {
                if let NoteEvent::Control { note, .. } | NoteEvent::Cleared { note, .. } = event {
                    self.out.per_note(port, address, note, event);
                }
            }
        } else if controller.ends_notes() {
            for key in (0..=u8::MAX).map_while(NoteNumber::new) {
                while let Some(id) = self.notes.receive_note_off(address, key) {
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

/// Whether a Registered Per-Note Controller reaches a plugin: #3, the pitch, or one that is an
/// expression.
fn is_expression(controller: RegisteredPerNoteController) -> bool {
    controller == RegisteredPerNoteController::Pitch7_25
        || expression::registered(controller, ControlValue::MIN).is_some()
}

fn channel(address: Address) -> u16 {
    u16::from(address.channel.get())
}

/// The note a note expression is of.
fn note_id(event: &Event<'_>) -> Option<NoteId> {
    match event {
        Event::NoteExpression { id, .. } => *id,
        _ => None,
    }
}

/// Where a note expression stands among those of its note.
fn rank(event: &Event<'_>) -> u8 {
    match event {
        Event::NoteExpression { expression, .. } => expression::rank(expression),
        _ => 0,
    }
}

/// The events of one packet, and what writing them keeps.
#[derive(Debug)]
struct Out {
    /// Its room is [`MAX_EVENTS`], which no packet passes.
    events: Vec<Event<'static>>,
    tunings: Losses,
}

impl Out {
    /// What the per-note state says of a note of `key`.
    fn per_note(&mut self, port: u16, address: Address, key: NoteNumber, event: NoteEvent<NoteId>) {
        match event {
            // A value a note no longer has of its own comes with its neutral value, which a
            // plugin is told like any other.
            NoteEvent::Control { id, control, .. } | NoteEvent::Cleared { id, control, .. } => {
                let expression = match control {
                    NoteControl::Pitch {
                        key: pitch,
                        per_note_bend,
                    } => {
                        let tuning = expression::tuning(key, pitch + per_note_bend);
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
                    self.expression(port, address, key, id, expression);
                }
            }
            // The `NoteOn` and `NoteOff` are written from the message, which has the velocity, and
            // the Note Off of a note forgotten for room names no id.
            NoteEvent::Started { .. } | NoteEvent::Released { .. } | NoteEvent::Dropped { .. } => {}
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

    /// The MIDI 1.0 messages `voice` translates to (M2-104 Appendix D.2). Every message given here
    /// has some.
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
