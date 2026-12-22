use tutti_units::{Amplitude, Normalized, Pan, Semitones};

/// A change to one sounding note, in the unit both formats mean.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Expression {
    /// The note's gain.
    Volume(Amplitude),
    /// Where the note sits between left and right.
    Pan(Pan),
    /// How far the note is detuned from its key.
    Tuning(Semitones),
    /// The vibrato amount.
    Vibrato(Normalized),
    /// The expression amount.
    Expression(Normalized),
    /// The brightness.
    Brightness(Normalized),
    /// The pressure on the note's key (polyphonic aftertouch).
    Pressure(Normalized),
}
