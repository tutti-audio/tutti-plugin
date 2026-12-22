//! VST 3's note expressions, each a value of `0..=1` (`ivstnoteexpression.h`). Pressure is no note expression there but
//! polyphonic key pressure.

use tutti_plugin_types::Expression;
use tutti_units::{RoundFrom, TryRoundFrom};
use tutti_vst3::{ExpressionPan, ExpressionTuning, ExpressionVolume, NoteExpression, NoteId};

/// Whether VST 3 carries the value: a volume of at most 4, a tuning of at most 120 semitones either way; the other
/// expressions' types hold nothing else.
pub(crate) fn fits(expression: &Expression) -> bool {
    match *expression {
        Expression::Volume(volume) => ExpressionVolume::try_round_from(volume).is_ok(),
        Expression::Tuning(tuning) => ExpressionTuning::try_round_from(tuning).is_ok(),
        _ => true,
    }
}

/// The note expression `expression` is for `note`; `None` for pressure, and for a value [`fits`] refuses.
pub(crate) fn note_expression(
    note: Option<NoteId>,
    expression: Expression,
) -> Option<NoteExpression> {
    Some(match expression {
        Expression::Volume(value) => {
            NoteExpression::volume(note, ExpressionVolume::try_round_from(value).ok()?)
        }
        Expression::Pan(value) => NoteExpression::pan(note, ExpressionPan::round_from(value)),
        Expression::Tuning(value) => {
            NoteExpression::tuning(note, ExpressionTuning::try_round_from(value).ok()?)
        }
        Expression::Vibrato(value) => NoteExpression::vibrato(note, value),
        Expression::Expression(value) => NoteExpression::expression(note, value),
        Expression::Brightness(value) => NoteExpression::brightness(note, value),
        Expression::Pressure(_) => return None,
    })
}
