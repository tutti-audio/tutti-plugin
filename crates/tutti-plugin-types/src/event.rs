use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_param::ParamId;
use tutti_units::{Bipolar, Normalized, Velocity};

use crate::{Expression, NoteId, OutNoteId};

/// One event a plugin is given in a block.
///
/// Its place in the block is the offset of the `tutti_events::Timed` around it. `port` is the index of an event
/// port and `channel` is counted from 0; the value does not check either against the plugin's
/// [`Ports`](crate::Ports).
///
/// With the `serde` feature, [`SysEx`](Self::SysEx) borrows its bytes from the input, so it reads only from a
/// format that can lend them (not from a JSON array, and no event reads from an `io::Read`).
///
/// ```
/// use tutti_events::{Events, Timed};
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_types::{Event, NoteId};
/// use tutti_units::{Samples, Velocity};
///
/// let on = Event::NoteOn {
///     port: 0,
///     channel: 0,
///     key: NoteNumber::new(60).unwrap(),
///     velocity: Velocity::new(0.5).unwrap(),
///     id: NoteId::new(1),
/// };
/// let block = [Timed::new(Samples::new(32), on)];
/// assert!(Events::new(&block, Samples::new(512)).is_ok());
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Event<'a> {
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
        /// The id later events name the note by.
        id: Option<NoteId>,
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
        /// The id the note was started with.
        id: Option<NoteId>,
    },
    /// A note stops at once, with no release: CLAP's `CLAP_EVENT_NOTE_CHOKE`. It reaches a CLAP port that takes CLAP
    /// note events; VST 3 has no choke, and neither has MIDI 1.0.
    ///
    /// With an `id` it is that note. With none it is every note of the key (CLAP `events.h`: -1 is a wildcard),
    /// unlike a [`NoteOff`](Self::NoteOff) with no id, which releases the oldest.
    ///
    /// Among the note-ons at its offset it keeps the place it was pushed in: pushed before a note-on, it cuts what the
    /// key had, a release tail too, and the new note sounds; pushed after, it cuts the new note as well.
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
    /// One sounding note changes.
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
    /// A MIDI 1.0 Channel Voice message. A note is a [`NoteOn`](Self::NoteOn) or a
    /// [`NoteOff`](Self::NoteOff), which keep the fine velocity and the id.
    Midi {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The message.
        message: Message,
    },
    /// A System Exclusive message, which has no channel.
    SysEx {
        /// The event port.
        port: u16,
        /// The message's bytes, passed on as they are.
        #[cfg_attr(feature = "serde", serde(borrow, with = "serde_bytes"))]
        data: &'a [u8],
    },
}

/// A parameter takes a value: it has `value` from the event's offset on, a step and not the end of a ramp.
///
/// ```
/// use tutti_param::ParamId;
/// use tutti_plugin_types::ParamChange;
/// use tutti_units::Normalized;
///
/// let change = ParamChange {
///     id: ParamId::new(7),
///     value: Normalized::new(0.5).unwrap(),
/// };
/// assert_eq!(change.value.get(), 0.5);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParamChange {
    /// The id the plugin gave the parameter.
    pub id: ParamId,
    /// The new value, over the parameter's range.
    pub value: Normalized,
}

/// A parameter is modulated: from the event's offset on the plugin adds `amount` to the parameter's value, until the
/// next modulation of the parameter. An amount of 0 ends it.
///
/// It is not a value. The parameter's value and what the plugin saves stay what they are, and the plugin hears the
/// sum (CLAP `events.h`: "The value heard is: param_value + param_mod"). Only a parameter with
/// [`ParamFlags::MODULATABLE`](crate::ParamFlags::MODULATABLE) takes one.
///
/// ```
/// use tutti_param::ParamId;
/// use tutti_plugin_types::ParamModulation;
/// use tutti_units::Bipolar;
///
/// // A quarter of the range down from the value.
/// let modulation = ParamModulation {
///     id: ParamId::new(7),
///     amount: Bipolar::new(-0.25).unwrap(),
/// };
/// assert_eq!(modulation.amount.get(), -0.25);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParamModulation {
    /// The id the plugin gave the parameter.
    pub id: ParamId,
    /// The offset, as a share of the parameter's range: 1 is its whole length.
    pub amount: Bipolar,
}

/// One event a plugin writes in a block: what both formats let a plugin emit.
///
/// `port` is the index of an output event port and `channel` is counted from 0.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum OutEvent {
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
    /// A MIDI 1.0 Channel Voice message.
    Midi {
        /// The event port.
        port: u16,
        /// The channel.
        channel: u16,
        /// The message.
        message: Message,
    },
}
