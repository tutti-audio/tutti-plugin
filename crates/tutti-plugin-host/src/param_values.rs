//! Parameter values, for a caller that carries them between the controller and the processor itself.
//!
//! [`Controller::set`] does all of this in one call, where the two are in one process.

use tutti_buffers::Float;
use tutti_plugin_types::{Error, ParamChange, ParamId, PushError};
use tutti_units::Normalized;

use crate::{Controller, Processor};

/// Gives the processor a value to set, at offset 0 of the next block or flush.
///
/// # Errors
///
/// The change back, when the plugin has no such parameter, it is read-only or its declared range is none.
pub fn set_value<F: Float>(
    processor: &mut Processor<F>,
    change: ParamChange,
) -> Result<(), PushError<ParamChange>> {
    processor.set_value(change)
}

/// Whether a value given with [`set_value`] still waits for the plugin to take it.
pub fn values_waiting<F: Float>(processor: &Processor<F>) -> bool {
    processor.values_waiting()
}

/// Each parameter a CLAP plugin's blocks began or ended a gesture on since the last call, and whether one is open now.
pub fn take_gestures<F: Float>(processor: &mut Processor<F>, changed: impl FnMut(ParamId, bool)) {
    processor.take_gestures(changed);
}

/// Whether blocks and flushes since the last call left something that only [`Controller::take_notices`] passes on: an
/// edit of a CLAP plugin's user, or a value a VST 3 edit controller is to be told. What a plugin raises itself runs the
/// host's wake instead. Like [`Processor::process`] it never allocates, frees, locks or waits.
pub fn take_for_controller<F: Float>(processor: &mut Processor<F>) -> bool {
    processor.take_for_controller()
}

/// Tells a VST 3 edit controller a value whose processor is given it with [`set_value`].
///
/// # Errors
///
/// Those of [`Controller::set`]; for CLAP, only the ones for the id and a read-only parameter.
pub fn tell_edit_controller(
    controller: &mut Controller,
    id: ParamId,
    value: Normalized,
) -> Result<(), Error> {
    controller.tell_edit_controller(id, value)
}

/// Every parameter listed at activation, with the error [`Controller::set`] answers for it whatever the value.
pub fn set_refusals(controller: &mut Controller) -> Vec<(ParamId, Option<Error>)> {
    controller.set_refusals()
}
