//! CLAP's note expressions, which take the units as they are.

use tutti_clap::Expression as Clap;
use tutti_plugin_types::Expression;
use tutti_units::RoundFrom;

/// Whether CLAP carries the value.
pub(crate) fn fits(expression: &Expression) -> bool {
    clap(*expression).is_in_range()
}

/// The expression as CLAP says it.
pub(crate) fn clap(expression: Expression) -> Clap {
    match expression {
        Expression::Volume(value) => Clap::Volume(value),
        Expression::Pan(value) => Clap::Pan(RoundFrom::round_from(value)),
        Expression::Tuning(value) => Clap::Tuning(value),
        Expression::Vibrato(value) => Clap::Vibrato(value),
        Expression::Expression(value) => Clap::Expression(value),
        Expression::Brightness(value) => Clap::Brightness(value),
        Expression::Pressure(value) => Clap::Pressure(value),
    }
}
