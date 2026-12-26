//! VST 3's note expressions, each a value of `0..=1` (`ivstnoteexpression.h`). Pressure is no note
//! expression there but polyphonic key pressure.

use tutti_plugin_types::Expression;
use tutti_units::{Amplitude, Pan, RoundFrom, Semitones, TryRoundFrom};
use tutti_vst3::{
    ExpressionPan, ExpressionTuning, ExpressionVolume, NoteExpression, NoteExpressionTypeId, NoteId,
};

/// The note expression `expression` is for `note`; `None` for pressure, and for a value past what
/// VST 3 carries.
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

/// The expression a note expression is; `None` for a type that is none of the shared ones, such as
/// one of the plugin's own.
pub(crate) fn from_vst3(event: &NoteExpression) -> Option<Expression> {
    if let Some(value) = event.volume_value() {
        return Some(Expression::Volume(Amplitude::round_from(value)));
    }
    if let Some(value) = event.pan_value() {
        return Some(Expression::Pan(Pan::round_from(value)));
    }
    if let Some(value) = event.tuning_value() {
        return Some(Expression::Tuning(Semitones::round_from(value)));
    }
    Some(match event.type_id {
        NoteExpressionTypeId::VIBRATO => Expression::Vibrato(event.value),
        NoteExpressionTypeId::EXPRESSION => Expression::Expression(event.value),
        NoteExpressionTypeId::BRIGHTNESS => Expression::Brightness(event.value),
        _ => return None,
    })
}
