//! The converter and `to_ump` through the public API. The figures are M2-104's (section numbers below), M2-125's for
//! the volume curve and the formats' own for the tuning range.

mod allocation;
mod channel;
mod notes;
mod per_note;
mod refusals;
mod support;
mod system_exclusive;
mod to_ump;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
