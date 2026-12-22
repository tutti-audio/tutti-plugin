//! Universal MIDI Packets (M2-104) to and from a plugin's events.
//!
//! A [`Converter`] turns each channel voice packet into the [`Event`](tutti_plugin_types::Event)s a host pushes to a
//! plugin, and [`to_ump`] turns a plugin's [`OutEvent`](tutti_plugin_types::OutEvent) into a packet. Only
//! [`Converter::new`] allocates. An event has no place in a block: the app puts it in a `Timed` at the packet's
//! offset.
//!
//! ```
//! use tutti_plugin_ump::Converter;
//! use tutti_plugin_ump::tutti_plugin_types::Event;
//! use tutti_plugin_ump::tutti_ump::Ump;
//! use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
//! use tutti_plugin_ump::tutti_units::Semitones;
//!
//! let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
//! // A MIDI 2.0 Note On of key 60 at full velocity, on Group 0 and channel 0.
//! let packet = Ump::masked([0x4090_3C00, 0xFFFF_0000, 0, 0]);
//! let events = converter.convert(0, packet);
//! assert!(matches!(events, [Event::NoteOn { port: 0, id: Some(_), .. }]));
//! ```
//!
//! # What each message becomes
//!
//! A MIDI 1.0 message is read as its MIDI 2.0 form (M2-104 Appendix D.3): a Note On of velocity 0 is a Note Off. The
//! Control Changes that have no such form (0, 6, 32, 38 and 98 to 101, D.3.3) pass as they are, as
//! [`Event::Midi`](tutti_plugin_types::Event::Midi). "Down" below is the Default Translation to MIDI 1.0 (D.2), each
//! message an `Event::Midi`.
//!
//! | MIDI 2.0 message | What a plugin is given |
//! |---|---|
//! | Note On | `NoteOn` with a new id, the key's stored per-note values, a `Tuning` if it is not at its key. Velocity 0 is a Note On (D.3.1) |
//! | Attribute Pitch 7.9 | `Tuning` = pitch - key, for this note alone (7.4.15.3) |
//! | Note Off | `NoteOff` with the id of the key's oldest note that has had none, else no id |
//! | Poly Pressure | `Pressure` to each note of the key |
//! | Registered Per-Note Controller #3 | `Tuning` = pitch - key (7.4.15.2) |
//! | #7 Volume | `Volume` = x², the curve of M2-125's drum map profile (40 log10 x dB) |
//! | #10 Pan | `Pan`, `0x8000_0000` the centre |
//! | #11 Expression | `Expression` = x (this crate's choice) |
//! | #74 | `Brightness`, `0x8000_0000` = 0.5 (that 0.5 is neutral in a plugin is this crate's choice) |
//! | #77 Vibrato Depth | `Vibrato` = x (this crate's choice) |
//! | Per-Note Pitch Bend | `Tuning` = (told pitch or key) + bend × sensitivity - key |
//! | Per-Note Management | Reset: each expression sent for the key returns to its neutral. Detach: the key's notes hear no more |
//! | RPN 0/7, also relative | consumed: the per-note bend sensitivity (7.4.13), which retunes bent notes |
//! | Other Registered and Assignable Controllers | down: four Control Changes (D.2.3) |
//! | Program Change | down: with a bank, Bank Select (CC 0, CC 32) first (D.2.4) |
//! | Channel Pressure, Pitch Bend, Control Change | down |
//! | CC 121 | down, then `Pressure` 0 to the notes whose key had a pressure (RP-015) |
//! | CC 120 and 123 to 127 | down, then a `NoteOff` of velocity 0.5 for each note that has had none |
//!
//! The neutrals are volume 1, pan centre, tuning 0, pressure 0, and, as this crate's choice, vibrato 0, expression 1
//! and brightness 0.5. A plugin may declare other defaults for its note expressions.
//!
//! The channel's Pitch Bend is not part of a note's `Tuning`: the plugin adds the two (7.4.15). The controllers with no
//! expression (the other registered ones, every assignable per-note one), the other relative controllers, a Control
//! Change that a MIDI 2.0 receiver ignores (7.4.6), and attributes but Pitch 7.9 on a Note On are
//! [counted](Counts).
//!
//! # Notes and ids
//!
//! Every `NoteOn` has an id, counted from 0 across ports and Groups. An id comes round again after 2^31 notes. A key
//! (of one Group and channel) keeps [`LIVE_NOTES`](tutti_ump::per_note::LIVE_NOTES) notes for per-note messages, a
//! released one still hearing them. When more are down on one key, the dropped note's `NoteOff` has no id, and the host
//! stops its oldest note on the key; a Channel Mode message (CC 120 and 123 to 127) writes no `NoteOff` for it.
//!
//! The port is the app's: it maps a packet's Group itself. Notes are told apart by Group, channel and key, not by
//! port, so two Groups go to two ports and one Group to one. A port that takes MIDI only refuses a note expression at
//! the host's push.
//!
//! # What an app does itself
//!
//! - **SysEx.** It assembles SysEx7 packets with `tutti_ump::sysex7::Assembler`, frames the message between `0xF0`
//!   and `0xF7` with `tutti_midi1::data_format::system_exclusive`, and pushes it as `Event::SysEx`. That a plugin
//!   expects the two bytes is this crate's choice. SysEx8 and Mixed Data Sets have no plugin event.
//! - **System messages.** There is no event for them: the clock and the song position are the block's
//!   [`Transport`](tutti_plugin_types::Transport), and so are Flex Data's tempo and time signature.
//! - **Utility and Stream messages.** Timestamps are the app's timing, and a Stream message is the endpoint's own
//!   conversation.

#![forbid(unsafe_code)]

mod converter;
mod expression;
mod to_ump;

pub use converter::{Converter, Counts, MAX_EVENTS};
pub use to_ump::{ToUmpError, to_ump};
pub use tutti_midi1;
pub use tutti_plugin_types;
pub use tutti_ump;
pub use tutti_units;
