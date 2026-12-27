//! MIDI 2.0's per-note controls as note expressions.

use tutti_midi_ci_profiles::drum_note_map::{volume_gain, volume_value};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_types::Expression;
use tutti_ump::midi2::{ControlValue, Pitch, RegisteredPerNoteController};
use tutti_units::{Bipolar, Db, Normalized, Pan, RoundFrom, Semitones};

/// The furthest from its key a note can be tuned, in semitones, in CLAP (`events.h`) and VST 3
/// (`ivstnoteexpression.h`).
const MOST_TUNING: f64 = 120.0;

/// The `Tuning` of a note of `key` that sounds at `pitch`, in semitones from key 0; `None` past
/// what the formats carry.
pub(crate) fn tuning(key: NoteNumber, pitch: Semitones) -> Option<Expression> {
    let semitones = pitch.get() - f64::from(key.get());
    (semitones.abs() <= MOST_TUNING).then(|| Expression::Tuning(Semitones::new(semitones)))
}

/// The expression a Registered Per-Note Controller other than #3 (the pitch) is; `None` for one
/// that is none.
pub(crate) fn registered(
    controller: RegisteredPerNoteController,
    value: ControlValue,
) -> Option<Expression> {
    use RegisteredPerNoteController as C;
    let x = Normalized::round_from(value);
    // Centred: -1 to 1, with 0x8000_0000 exactly 0.
    let b = Bipolar::round_from(value).get();
    Some(match controller {
        // The curve of M2-125's drum map profile: an amplitude of x squared.
        C::Volume => Expression::Volume(volume_gain(value).to_amplitude()),
        C::Pan => Expression::Pan(Pan::clamped(b)),
        C::Expression => Expression::Expression(x),
        C::SoundController5 => Expression::Brightness(Normalized::clamped((b + 1.0) / 2.0)),
        C::SoundController8 => Expression::Vibrato(x),
        _ => return None,
    })
}

/// The Registered Per-Note Controller and value that [`registered`] and [`tuning`] read as
/// `expression` on a note of `key`; `None` for a value the controller does not carry, and for
/// pressure, which is no controller.
pub(crate) fn controller(
    key: NoteNumber,
    expression: Expression,
) -> Option<(RegisteredPerNoteController, ControlValue)> {
    use RegisteredPerNoteController as C;
    let centred = |b: f64| ControlValue::round_from(Bipolar::clamped(b));
    let unit = |x: Normalized| ControlValue::round_from(x);
    Some(match expression {
        // The curve ends at an amplitude of 1, so none above it has a value.
        Expression::Volume(v) => (C::Volume, volume_value(Db::from_amplitude(v))?),
        Expression::Pan(v) => (C::Pan, centred(v.get())),
        Expression::Tuning(v) => {
            let semitones = f64::from(key.get()) + v.get();
            // The pitch is Q7.25: from 0 up to, and not, 128.
            if !(0.0..128.0).contains(&semitones) {
                return None;
            }
            let pitch = Pitch::from(key).offset_by(v);
            (C::Pitch7_25, ControlValue::new(pitch.q7_25()))
        }
        Expression::Vibrato(v) => (C::SoundController8, unit(v)),
        Expression::Expression(v) => (C::Expression, unit(v)),
        Expression::Brightness(v) => (C::SoundController5, centred(2.0 * v.get() - 1.0)),
        Expression::Pressure(_) => return None,
    })
}

/// Where `expression` stands among the expressions of a note.
pub(crate) fn rank(expression: &Expression) -> u8 {
    match expression {
        Expression::Volume(_) => 0,
        Expression::Pan(_) => 1,
        Expression::Tuning(_) => 2,
        Expression::Vibrato(_) => 3,
        Expression::Expression(_) => 4,
        Expression::Brightness(_) => 5,
        Expression::Pressure(_) => 6,
    }
}
