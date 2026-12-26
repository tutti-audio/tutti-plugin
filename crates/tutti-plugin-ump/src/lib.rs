//! Converts between MIDI 2.0 messages and plugin events.
//!
//! Use it when your app has a MIDI 2.0 device and a plugin to play with it. A *plugin* is an
//! instrument or effect that your app loads.
//!
//! A [`Converter`] turns the messages of a MIDI input into [`Event`](tutti_plugin_types::Event)s
//! for a plugin. [`to_ump`](fn@to_ump) turns what a plugin sends back into messages.
//!
//! A message travels as a *Universal MIDI Packet* (UMP), the packet format of MIDI 2.0. MIDI 1.0
//! messages in that format are accepted too.
//!
//! # Examples
//!
//! A note-on for middle C, as the event a plugin is given:
//!
//! ```
//! use tutti_plugin_ump::Converter;
//! use tutti_plugin_ump::tutti_midi1::MidiChannel;
//! use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
//! use tutti_plugin_ump::tutti_plugin_types::Event;
//! use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
//! use tutti_plugin_ump::tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
//! use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
//! use tutti_plugin_ump::tutti_units::Semitones;
//!
//! // A full pitch bend moves a note by 48 semitones, unless the MIDI device says otherwise.
//! let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
//!
//! let note_on = ChannelVoice::NoteOn {
//!     note: NoteNumber::new(60).unwrap(),
//!     velocity: Velocity::MAX,
//!     attribute: Attribute::NoAttributeData,
//! };
//! let address = Address {
//!     group: Group::new(0).unwrap(),
//!     channel: MidiChannel::new(0).unwrap(),
//! };
//! let packet = Ump::from(Message::midi2(address, note_on));
//!
//! let events = converter.convert(0, packet);
//! assert!(matches!(events, [Event::NoteOn { .. }]));
//! ```
//!
//! An event does not say when it happens. Wrap it in a `Timed` with the time of the packet, and
//! push it to the plugin.
//!
//! # The way out
//!
//! [`to_ump`](fn@to_ump) gives the packets of one event a plugin sent, SysEx messages and note
//! expressions included.
//!
//! These have no packet, and are a [`ToUmpError`]. Count them if your app needs to know:
//!
//! - A control change that MIDI 2.0 only knows as part of a larger message.
//! - A channel above 15.
//! - SysEx bytes that are no whole message.
//! - A note expression that names no channel and key, as a VST 3 plugin's: fill them in from the
//!   note-on with its id.
//! - A volume above 1, or a tuning past the pitches MIDI 2.0 has.
//!
//! # What you have to handle yourself
//!
//! - **SysEx** (System Exclusive, a maker's own messages of any length): put the packets together
//!   with `tutti_ump::sysex7::Assembler`, add `0xF0` and `0xF7` with
//!   `tutti_midi1::data_format::system_exclusive`, and push the result as `Event::SysEx`. Plugins
//!   have no events for SysEx8 and Mixed Data Sets.
//! - **Clock, song position, tempo and time signature:** tell the plugin with the block's
//!   [`Transport`](tutti_plugin_types::Transport).
//! - **Utility and Stream messages:** these are between your app and the MIDI device.
//!
//! # Notes and ids
//!
//! Each note gets an id of its own, so that messages for one note, such as a per-note pitch bend,
//! reach only that note. Notes are told apart by group, channel and key.
//!
//! A key remembers up to [`LIVE_NOTES`](tutti_ump::per_note::LIVE_NOTES) notes, including released
//! ones that may still sound. If there are more, the note-off of the forgotten note has no id, and
//! the plugin releases the oldest note of the key instead. A Channel Mode message then gives no
//! note-off for the forgotten one. Ids start again after 2^31 notes.
//!
//! # Which port to use
//!
//! You choose the plugin port for each packet. Always use the same port for a group, and another
//! one for each group.
//!
//! Notes are told apart by group and not by port, and an event does not say which group it came
//! from. A port that only takes MIDI refuses note expressions when you push them.
//!
//! # What each message becomes
//!
//! The numbers in brackets are sections of the MIDI 2.0 specification (M2-104). "As MIDI 1.0" means
//! the specification's own translation (D.2), as [`Event::Midi`](tutti_plugin_types::Event::Midi).
//!
//! | MIDI 2.0 message | Events for the plugin |
//! |---|---|
//! | Note On | `NoteOn` with a new id, then the values set for the key before, and a `Tuning` if the note is not at the pitch of its key. A velocity of 0 is still a note-on (D.3.1) |
//! | Attribute Pitch 7.9 of a Note On | `Tuning` for this note (7.4.15.3) |
//! | Note Off | `NoteOff` for the oldest note of the key that is not released yet, or without an id if there is none |
//! | Poly Pressure | `Pressure` for each note of the key |
//! | Registered Per-Note Controller 3 | `Tuning` (7.4.15.2) |
//! | Registered Per-Note Controller 7, Volume | `Volume`, the square of the value, as in M2-125's drum map profile |
//! | Registered Per-Note Controller 10, Pan | `Pan` |
//! | Registered Per-Note Controller 11, Expression | `Expression` |
//! | Registered Per-Note Controller 74 | `Brightness` |
//! | Registered Per-Note Controller 77, Vibrato Depth | `Vibrato` |
//! | Per-Note Pitch Bend | `Tuning`: the bend, added to the pitch the note was given |
//! | Per-Note Management | Reset: every expression of the key goes back to its neutral value. Detach: later per-note messages no longer reach the key's notes |
//! | RPN 0/7, also relative | `Tuning` for notes that are bent. It sets how far a per-note pitch bend goes (7.4.13) |
//! | Other Registered and Assignable Controllers | as MIDI 1.0: four control changes (D.2.3) |
//! | Program Change | as MIDI 1.0, after two bank select messages if it has a bank (D.2.4) |
//! | Channel Pressure, Pitch Bend, Control Change | as MIDI 1.0 |
//! | Control Change 121 | as MIDI 1.0, then `Pressure` 0 for the notes that had a pressure (RP-015) |
//! | Control Changes 120 and 123 to 127 | as MIDI 1.0, then a `NoteOff` with a velocity of 0.5 for each note that is not released yet |
//!
//! MIDI 1.0 messages are first translated to MIDI 2.0 (D.3), so a note-on with a velocity of 0 is
//! a note-off.
//!
//! Control changes 0, 6, 32, 38 and 98 to 101 have no translation. They are passed on from a MIDI
//! 1.0 message (D.3.3), and ignored in a MIDI 2.0 one (7.4.6).
//!
//! The channel's pitch bend is not added to a note's `Tuning`: the plugin adds the two itself
//! (7.4.15).
//!
//! These have no event and are [counted](Counts):
//!
//! - the other per-note controllers
//! - the other relative controllers
//! - the ignored control changes
//! - note attributes other than the pitch of a note-on
//!
//! # Values the specification leaves open
//!
//! The specification does not say what a plugin should make of expression, brightness and vibrato.
//! This crate passes the value on unchanged.
//!
//! The neutral values are 1 for volume and expression, the centre for pan, 0.5 for brightness, and
//! 0 for the rest. A plugin may have other defaults.

#![forbid(unsafe_code)]

mod converter;
mod expression;
mod to_ump;

pub use converter::{Converter, Counts, MAX_EVENTS};
pub use to_ump::{Packets, ToUmpError, to_ump};
pub use tutti_midi1;
pub use tutti_plugin_types;
pub use tutti_ump;
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
