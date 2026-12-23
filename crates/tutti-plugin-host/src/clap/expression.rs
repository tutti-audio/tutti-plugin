//! CLAP's note expressions, which take the units as they are but for a volume of zero.
//!
//! `clap/events.h` gives a volume the range `0 < x <= 4`, open at zero, and `Expression::Volume` of zero is silence in
//! both formats, so a volume of zero goes as the smallest positive normal value: it is within the header's range, and
//! no flush of denormals makes it zero.

use tutti_clap::Expression as Clap;
use tutti_plugin_types::Expression;
use tutti_units::{Amplitude, RoundFrom};

/// The expression as CLAP says it: a volume of zero is [`f64::MIN_POSITIVE`].
pub(crate) fn clap(expression: Expression) -> Clap {
    match expression {
        Expression::Volume(value) if value.get() == 0.0 => Clap::Volume(
            Amplitude::new(f64::MIN_POSITIVE).expect("a positive number is an amplitude"),
        ),
        Expression::Volume(value) => Clap::Volume(value),
        Expression::Pan(value) => Clap::Pan(RoundFrom::round_from(value)),
        Expression::Tuning(value) => Clap::Tuning(value),
        Expression::Vibrato(value) => Clap::Vibrato(value),
        Expression::Expression(value) => Clap::Expression(value),
        Expression::Brightness(value) => Clap::Brightness(value),
        Expression::Pressure(value) => Clap::Pressure(value),
    }
}

/// The expression CLAP says; `None` for a kind added since.
pub(crate) fn from_clap(expression: Clap) -> Option<Expression> {
    Some(match expression {
        Clap::Volume(value) => Expression::Volume(value),
        Clap::Pan(value) => Expression::Pan(RoundFrom::round_from(value)),
        Clap::Tuning(value) => Expression::Tuning(value),
        Clap::Vibrato(value) => Expression::Vibrato(value),
        Clap::Expression(value) => Expression::Expression(value),
        Clap::Brightness(value) => Expression::Brightness(value),
        Clap::Pressure(value) => Expression::Pressure(value),
        _ => return None,
    })
}
