//! The types' tests: plain values in, plain values out.

mod activation;
mod error;
mod event;
mod instance;
mod note;
mod notice;
mod output;
mod param;
mod ports;
mod push;
mod reply;
#[cfg(feature = "serde")]
mod serde;
mod setup;
mod source;
mod state;

/// What a test runs inside `assert_no_alloc` aborts the process on an allocation or a free.
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
