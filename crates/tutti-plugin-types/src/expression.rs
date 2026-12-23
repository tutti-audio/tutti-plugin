use tutti_units::{Amplitude, Normalized, Pan, Semitones};

/// A change to a note that is sounding.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Expression {
    /// How loud the note is.
    Volume(Amplitude),
    /// Where the note is between left and right.
    Pan(Pan),
    /// How far the note is from the pitch of its key.
    Tuning(Semitones),
    /// How much vibrato the note has.
    Vibrato(Normalized),
    /// The note's expression, as in MIDI's expression controller.
    Expression(Normalized),
    /// How bright the note is.
    Brightness(Normalized),
    /// How hard the key is pressed down after the note started (polyphonic aftertouch).
    Pressure(Normalized),
}
