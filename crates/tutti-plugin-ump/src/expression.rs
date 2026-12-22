//! MIDI 2.0's per-note controls as note expressions, and each expression's neutral value.

use tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_types::Expression;
use tutti_ump::midi2::{BendValue, ControlValue, Pitch, RegisteredPerNoteController};
use tutti_units::{Amplitude, Bipolar, Normalized, Pan, RoundFrom, Semitones};

/// The furthest from its key a note can be tuned, in semitones, in CLAP (`events.h`) and VST 3
/// (`ivstnoteexpression.h`).
const MOST_TUNING: f64 = 120.0;

/// The `Tuning` of a note of `key` that sounds at `pitch`; `None` past what the formats carry.
pub(crate) fn tuning(key: NoteNumber, pitch: Pitch) -> Option<Expression> {
    let semitones = pitch.note_number().get() - f64::from(key.get());
    (semitones.abs() <= MOST_TUNING).then(|| Expression::Tuning(Semitones::new(semitones)))
}

/// The expression a Registered Per-Note Controller other than #3 (the pitch) is; `None` for one that is none.
pub(crate) fn registered(
    controller: RegisteredPerNoteController,
    value: ControlValue,
) -> Option<Expression> {
    use RegisteredPerNoteController as C;
    let x = Normalized::round_from(value);
    // Centred: -1 to 1, with 0x8000_0000 exactly 0.
    let b = Bipolar::round_from(BendValue::new(value.get())).get();
    Some(match controller {
        // M2-125's drum map profile: 40 log10 x dB, an amplitude of x squared.
        C::Volume => Expression::Volume(Amplitude::clamped(x.get() * x.get())),
        C::Pan => Expression::Pan(Pan::clamped(b)),
        C::Expression => Expression::Expression(x),
        C::SoundController5 => Expression::Brightness(Normalized::clamped((b + 1.0) / 2.0)),
        C::SoundController8 => Expression::Vibrato(x),
        _ => return None,
    })
}

/// Each kind of expression at its neutral value.
fn neutral_values() -> [Expression; 7] {
    [
        Expression::Volume(Amplitude::clamped(1.0)),
        Expression::Pan(Pan::clamped(0.0)),
        Expression::Tuning(Semitones::new(0.0)),
        Expression::Vibrato(Normalized::clamped(0.0)),
        Expression::Expression(Normalized::clamped(1.0)),
        Expression::Brightness(Normalized::clamped(0.5)),
        Expression::Pressure(Normalized::clamped(0.0)),
    ]
}

/// The bit that stands for the kind of `expression` in a set of kinds.
pub(crate) fn kind(expression: &Expression) -> u8 {
    1 << match expression {
        Expression::Volume(_) => 0,
        Expression::Pan(_) => 1,
        Expression::Tuning(_) => 2,
        Expression::Vibrato(_) => 3,
        Expression::Expression(_) => 4,
        Expression::Brightness(_) => 5,
        Expression::Pressure(_) => 6,
    }
}

/// The neutral value of each kind in `kinds`.
pub(crate) fn neutrals(kinds: u8) -> impl Iterator<Item = Expression> {
    neutral_values()
        .into_iter()
        .filter(move |e| kinds & kind(e) != 0)
}
