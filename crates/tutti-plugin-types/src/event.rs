use std::fmt;

use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_param::ParamId;
use tutti_units::{Bipolar, Normalized, RoundFrom, Velocity};

use crate::{Expression, NoteId, OutNoteId};

/// Something you send to a plugin while it plays: a note, a change to a note, or a MIDI message.
///
/// To say when it happens, wrap it in a `tutti_events::Timed` with an offset in samples from the
/// start of the block.
///
/// `port` is the index of one of the plugin's event input ports. `channel` counts from 0.
///
/// # Examples
///
/// Middle C, 32 samples into the block:
///
/// ```
/// use tutti_events::Timed;
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_types::Event;
/// use tutti_units::{Samples, Velocity};
///
/// let note = Event::NoteOn {
///     port: 0,
///     channel: 0,
///     key: NoteNumber::new(60).unwrap(),
///     velocity: Velocity::new(0.5).unwrap(),
///     id: None,
/// };
/// let event = Timed::new(Samples::new(32), note);
/// # let _ = event;
/// ```
///
/// # Serde
///
/// [`SysEx`](Self::SysEx) borrows its bytes, so events can only be read from data in memory, and
/// SysEx events only from a format that stores bytes as they are (not JSON).
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Event<'a> {
    /// Starts a note.
    NoteOn {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The key.
        key: NoteNumber,
        /// How hard the key was struck.
        velocity: Velocity,
        /// An id of your choice, so that later events can refer to this note.
        id: Option<NoteId>,
    },
    /// Releases a note.
    NoteOff {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The key.
        key: NoteNumber,
        /// How fast the key was released.
        velocity: Velocity,
        /// The id the note was started with.
        id: Option<NoteId>,
    },
    /// Stops a note at once, without letting it fade out. Only CLAP plugins support this.
    ///
    /// With an `id`, it stops that note. Without one it stops all notes of the key, unlike
    /// [`NoteOff`](Self::NoteOff), which then releases only the oldest.
    ///
    /// If you push a choke and a note-on for the same key at the same offset, the order matters. A
    /// choke pushed first stops the old notes and lets the new one sound. A choke pushed last stops
    /// the new one too.
    NoteChoke {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The key.
        key: NoteNumber,
        /// The id the note was started with; `None` for every note of the key.
        id: Option<NoteId>,
    },
    /// Changes a note that is sounding, such as its pitch or volume.
    NoteExpression {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The key.
        key: NoteNumber,
        /// The id the note was started with.
        id: Option<NoteId>,
        /// What changes, and to what.
        expression: Expression,
    },
    /// A MIDI 1.0 message for a channel, such as a control change or pitch bend.
    ///
    /// Use [`NoteOn`](Self::NoteOn) and [`NoteOff`](Self::NoteOff) for notes: MIDI notes are
    /// refused.
    Midi {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The message.
        message: Message,
    },
    /// A MIDI System Exclusive message.
    SysEx {
        /// The event port.
        port: u16,
        /// The message's bytes, passed on as they are.
        #[cfg_attr(feature = "serde", serde(borrow, with = "serde_bytes"))]
        data: &'a [u8],
    },
}

impl Event<'_> {
    /// For a plugin host, which keeps events beyond the bytes they borrow: every event but
    /// [`SysEx`](Event::SysEx), which has bytes.
    #[doc(hidden)]
    #[must_use]
    pub fn without_data(self) -> Option<Event<'static>> {
        Some(match self {
            Event::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            } => Event::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            },
            Event::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            } => Event::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            },
            Event::NoteChoke {
                port,
                channel,
                key,
                id,
            } => Event::NoteChoke {
                port,
                channel,
                key,
                id,
            },
            Event::NoteExpression {
                port,
                channel,
                key,
                id,
                expression,
            } => Event::NoteExpression {
                port,
                channel,
                key,
                id,
                expression,
            },
            Event::Midi {
                port,
                channel,
                message,
            } => Event::Midi {
                port,
                channel,
                message,
            },
            Event::SysEx { .. } => return None,
        })
    }
}

/// Sets a parameter to a value.
///
/// # Examples
///
/// ```
/// use tutti_param::ParamId;
/// use tutti_plugin_types::ParamChange;
/// use tutti_units::Normalized;
///
/// // The middle of the parameter's range.
/// let change = ParamChange {
///     id: ParamId::new(7),
///     value: Normalized::new(0.5).unwrap(),
/// };
///
/// // A pending value, such as one of `State::pending`, is the pair of the two.
/// let pending = (ParamId::new(7), Normalized::new(0.5).unwrap());
/// assert_eq!(ParamChange::from(pending), change);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParamChange {
    /// The parameter.
    pub id: ParamId,
    /// The new value, from 0 (the start of the parameter's range) to 1 (its end).
    pub value: Normalized,
}

impl From<(ParamId, Normalized)> for ParamChange {
    fn from((id, value): (ParamId, Normalized)) -> ParamChange {
        ParamChange { id, value }
    }
}

/// Moves a parameter away from its value, as an LFO does, without changing the value itself.
///
/// The plugin uses the sum of the value and the modulation. The modulation stays until the next one
/// for the same parameter; an amount of 0 ends it. It is not part of a saved state.
///
/// Only parameters with [`ParamFlags::MODULATABLE`](crate::ParamFlags::MODULATABLE) can be
/// modulated.
///
/// # Examples
///
/// ```
/// use tutti_param::ParamId;
/// use tutti_plugin_types::ParamModulation;
/// use tutti_units::Bipolar;
///
/// // Lower the parameter by a quarter of its range.
/// let modulation = ParamModulation {
///     id: ParamId::new(7),
///     amount: Bipolar::new(-0.25).unwrap(),
/// };
/// # let _ = modulation;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParamModulation {
    /// The parameter.
    pub id: ParamId,
    /// How far to move it, as a fraction of the parameter's range: 1 is the whole range.
    pub amount: Bipolar,
}

/// Something a plugin sends back while it plays, such as a note of an arpeggiator.
///
/// `port` is the index of one of the plugin's event output ports. `channel` counts from 0.
///
/// The bytes of a [`SysEx`](Self::SysEx) message are borrowed from the [`Output`](crate::Output) it
/// was read from.
///
/// # Feeding another plugin
///
/// [`Event::try_from`] turns what one plugin sends into what you can push to the next one.
///
/// # Serde
///
/// As [`Event`]: a [`SysEx`](Self::SysEx) event can only be read from data in memory, and only from
/// a format that stores bytes as they are.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum OutEvent<'a> {
    /// A note starts.
    NoteOn {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The key.
        key: NoteNumber,
        /// How hard the key was struck.
        velocity: Velocity,
        /// The id the plugin named, if any.
        id: Option<OutNoteId>,
    },
    /// A note is released.
    NoteOff {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The key.
        key: NoteNumber,
        /// How fast the key was released.
        velocity: Velocity,
        /// The id the plugin named, if any.
        id: Option<OutNoteId>,
    },
    /// A MIDI 1.0 Channel Voice message that is no note: a note the plugin writes as MIDI is a
    /// [`NoteOn`](Self::NoteOn) or [`NoteOff`](Self::NoteOff) too, without an id.
    Midi {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The message.
        message: Message,
    },
    /// A change to a note that is sounding, such as its pitch or volume.
    ///
    /// The plugin names the note by its channel and key, its id, or both. A CLAP plugin may leave
    /// any of the three out, which means every value of it. A VST 3 plugin names the id alone: take
    /// the channel and key from the [`NoteOn`](Self::NoteOn) with that id.
    NoteExpression {
        /// The event port.
        port: u16,
        /// The channel, if the plugin named one.
        channel: Option<u16>,
        /// The key, if the plugin named one.
        key: Option<NoteNumber>,
        /// The note's id, if the plugin named one.
        id: Option<OutNoteId>,
        /// What changes, and to what.
        expression: Expression,
    },
    /// A MIDI System Exclusive message.
    SysEx {
        /// The event port.
        port: u16,
        /// The message's bytes, as the plugin wrote them.
        #[cfg_attr(feature = "serde", serde(borrow, with = "serde_bytes"))]
        data: &'a [u8],
    },
}

impl OutEvent<'_> {
    /// Returns the event of a MIDI message a plugin sent: a [`NoteOn`](Self::NoteOn) or
    /// [`NoteOff`](Self::NoteOff) without an id for a note, and [`Midi`](Self::Midi) for anything
    /// else.
    ///
    /// A Note On with velocity 0 is a [`NoteOff`](Self::NoteOff), as MIDI 1.0 says. Its release
    /// velocity is [`Velocity::CENTER`].
    ///
    /// # Examples
    ///
    /// The two ways a plugin can release middle C:
    ///
    /// ```
    /// use tutti_midi1::U7;
    /// use tutti_midi1::channel_voice::{Message, NoteNumber};
    /// use tutti_plugin_types::OutEvent;
    /// use tutti_units::Velocity;
    ///
    /// let key = NoteNumber::new(60).unwrap();
    /// let silent = Message::NoteOn {
    ///     note: key,
    ///     velocity: U7::new(0).unwrap(),
    /// };
    /// assert!(matches!(
    ///     OutEvent::from_midi(0, 0, silent),
    ///     OutEvent::NoteOff { velocity: Velocity::CENTER, id: None, .. }
    /// ));
    /// ```
    #[must_use]
    pub fn from_midi(port: u16, channel: u16, message: Message) -> Self {
        match message {
            Message::NoteOn { note, velocity } if message.ended_note().is_none() => {
                OutEvent::NoteOn {
                    port,
                    channel,
                    key: note,
                    velocity: Velocity::round_from(velocity),
                    id: None,
                }
            }
            Message::NoteOn { note, .. } => OutEvent::NoteOff {
                port,
                channel,
                key: note,
                velocity: Velocity::CENTER,
                id: None,
            },
            Message::NoteOff { note, velocity } => OutEvent::NoteOff {
                port,
                channel,
                key: note,
                velocity: Velocity::round_from(velocity),
                id: None,
            },
            message => OutEvent::Midi {
                port,
                channel,
                message,
            },
        }
    }
}

/// The same event, as something to push to a plugin. The port, the channel and a SysEx message's
/// bytes are the same, and a note's id is kept.
///
/// A plugin may send its notes as MIDI messages, which a processor does not take as MIDI. So they
/// become notes, with no id, and their velocity of 0 to 127 as a [`Velocity`]:
///
/// - a MIDI Note On is a [`NoteOn`](Event::NoteOn);
/// - a MIDI Note Off is a [`NoteOff`](Event::NoteOff);
/// - a MIDI Note On with velocity 0 is a [`NoteOff`](Event::NoteOff), as MIDI 1.0 says. Its release
///   velocity is [`Velocity::CENTER`], which MIDI 2.0 gives a note released this way.
///
/// Every other MIDI message stays a [`Midi`](Event::Midi) message.
///
/// # Errors
///
/// A [`TryFromOutEventError`] if the event names something an [`Event`] cannot leave out or hold: a
/// note expression with no channel or no key, or a negative note id.
///
/// # Examples
///
/// What an arpeggiator sends, ready for a synth:
///
/// ```
/// use tutti_events::Timed;
/// use tutti_plugin_types::{Event, Output};
///
/// fn for_the_next_plugin(output: &Output) -> impl Iterator<Item = Timed<Event<'_>>> {
///     output.events().filter_map(|sent| {
///         let event = Event::try_from(sent.value).ok()?;
///         Some(Timed::new(sent.offset, event))
///     })
/// }
/// # let _ = for_the_next_plugin;
/// ```
impl<'a> TryFrom<OutEvent<'a>> for Event<'a> {
    type Error = TryFromOutEventError;

    fn try_from(sent: OutEvent<'a>) -> Result<Self, TryFromOutEventError> {
        let note_id = |id: Option<OutNoteId>| {
            id.map(|id| NoteId::new(id.get()).ok_or(TryFromOutEventError::NegativeNoteId(id)))
                .transpose()
        };
        Ok(match sent {
            OutEvent::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            } => Event::NoteOn {
                port,
                channel,
                key,
                velocity,
                id: note_id(id)?,
            },
            OutEvent::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            } => Event::NoteOff {
                port,
                channel,
                key,
                velocity,
                id: note_id(id)?,
            },
            OutEvent::Midi {
                port,
                channel,
                message,
            } => match OutEvent::from_midi(port, channel, message) {
                OutEvent::Midi { .. } => Event::Midi {
                    port,
                    channel,
                    message,
                },
                note => return Event::try_from(note),
            },
            OutEvent::NoteExpression {
                port,
                channel,
                key,
                id,
                expression,
            } => Event::NoteExpression {
                port,
                channel: channel.ok_or(TryFromOutEventError::NoChannel)?,
                key: key.ok_or(TryFromOutEventError::NoKey)?,
                id: note_id(id)?,
                expression,
            },
            OutEvent::SysEx { port, data } => Event::SysEx { port, data },
        })
    }
}

/// Why an [`OutEvent`] has no [`Event`] that says the same.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Event, Expression, OutEvent, TryFromOutEventError};
/// use tutti_units::Normalized;
///
/// // A note expression that names no channel, as a VST 3 plugin's do.
/// let sent = OutEvent::NoteExpression {
///     port: 0,
///     channel: None,
///     key: None,
///     id: None,
///     expression: Expression::Brightness(Normalized::new(0.5).unwrap()),
/// };
/// assert_eq!(Event::try_from(sent), Err(TryFromOutEventError::NoChannel));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TryFromOutEventError {
    /// A note expression names no channel.
    NoChannel,
    /// A note expression names no key.
    NoKey,
    /// The plugin named a note by an id it made up, which is no [`NoteId`].
    NegativeNoteId(OutNoteId),
}

impl fmt::Display for TryFromOutEventError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoChannel => f.write_str("the note expression names no channel"),
            Self::NoKey => f.write_str("the note expression names no key"),
            Self::NegativeNoteId(id) => {
                write!(
                    f,
                    "the note id {} is negative, which no note of yours has",
                    id.get()
                )
            }
        }
    }
}

impl std::error::Error for TryFromOutEventError {}
