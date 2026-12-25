//! The plugin as an Audio Unit of version 3: an `AUAudioUnit` subclass written on Apple's interface alone, registered
//! in the caller's own process by [`register_au`], so nothing is installed or signed.
//!
//! It is a music effect (`aumf`) with a main stereo input and output, a mono aux input, one MIDI cable in and the MIDI
//! output `Notes out`. A parameter's address is its number in the plugin, and its key path is its identifier, `Tone`'s
//! under the groups `voices` and `filter`. `Mode` and `Script` are indexed; `Hidden`, which Apple's interface cannot
//! hide, is not ramped or scheduled (`kAudioUnitParameterFlag_NonRealTime`); `Meter` is a read-only meter.
//!
//! # State
//!
//! `fullState` and `fullStateForDocument` are a dictionary with the transcript blob as an `NSData`; the two say what
//! the save is for. [`state_property_list`] and [`transcript_blob`] convert between that and the blob.
//!
//! # Triggers
//!
//! Told on the main thread when a state brings the `Script` value (or, at activation, when the resources are
//! allocated):
//!
//! | trigger | Audio Unit |
//! |---|---|
//! | `LATENCY`, `TAIL` | `latency`, `tailTime` change |
//! | `AUDIO_PORTS` | `outputBusses` changes |
//! | `RELOAD` | the invalidation notification about the unit |
//! | `VALUES` | `allParameterValues` changes |
//! | `INFO`, `ALL_PARAMS` | `parameterTree` changes |
//! | `EVERYTHING`, `TWICE`, `AT_ACTIVATION` | those of the above they name |
//! | `EDIT_*` | `setValue:originator:atHostTime:eventType:` with no originator: a gesture's begin and end are a touch and a release |
//! | `VALUES_AT_TRACK` | at the next context name, `Gain` is 0.25 and every value changed |
//! | `REFUSE_SAVE` | the state is nil |
//! | `EDITOR_RESIZE`, `EDITOR_OVERFLOW`, `EDITOR_FIXED`, `EDITOR_MODAL`, `NO_EDITOR` | the view controller's preferred size, a view that does not follow its window, a loop of its own, no user interface |
//! | `SURROUND_AUX`, `AMBISONIC_AUX` | the aux bus takes a 5.1 or first-order ambiX format |
//! | `INVALIDATE` | each render answers that the unit is invalidated |
//! | `NO_BYPASS` | `shouldBypassEffect` keeps no value |
//! | `REFUSE_CABLE` | `virtualMIDICableCount` is 2, and each message on the second is refused |
//!
//! The others have no counterpart in Apple's interface.
//!
//! # What a block sends
//!
//! The mode `MidiNotes` sends, one a frame from 0, the MIDI 1.0 messages `91 3C 64`, `91 3D 01`, `91 3C 00` and
//! `81 3D 20`. The mode `Emit` sends MIDI 2.0 on channel 1 (counted from 0) unless said otherwise:
//!
//! - frame 0: note on 60 at velocity `0x8000`, note on 61 at `0xC000`;
//! - frame 1: Control Change 74 of channel 2 at `0x80000000`, a Timing Clock, and the System Exclusive `F0 7D F7`;
//! - frame 2: note off 61 at velocity `0x4000`; of note 60 the registered per-note controllers 7 (`0x80000000`),
//!   10 (`0x40000000`), 11 (`0xC0000000`) and 74 (`0x80000000`), the poly pressure `0x20000000` and the per-note
//!   pitch bend `0xC0000000`; and the System Exclusive `F0 7D 01 02 03 04 05 F7`;
//! - frame 3: the System Exclusive `F0 7E F7`.

mod bus;
mod delivery;
mod midi;
mod params;
mod render;
mod state;
mod unit;
mod view;

pub use self::state::{state_property_list, transcript_blob};
pub use self::unit::register_au;
