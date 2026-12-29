//! A platform with no Audio Units: nothing is registered, no format is `Au`, and a load answers at once.

use std::sync::Arc;

use raw_window_handle::{HandleError, WindowHandle};
use tutti_plugin_host::{Reply, TryWaitError};
use tutti_plugin_types::Error;
use tutti_shared_plugin::transcript::Saved;

pub(crate) fn register() {}

pub(crate) fn register_ara() {}

pub(crate) fn keep(
    _: &mut tutti_plugin_host::Plugin,
    _: Box<dyn std::any::Any + Send>,
) -> Result<(), String> {
    unreachable!("no plugin here is an Audio Unit")
}

/// Nothing waits.
pub(crate) fn waker() -> ((), Arc<dyn Fn() + Send + Sync>) {
    ((), Arc::new(|| {}))
}

pub(crate) fn answer<T>(reply: &mut Reply<T>, (): &()) -> Result<T, Error> {
    answer_now(reply)
}

/// Nothing waits.
pub(crate) fn pump_until(ready: impl Fn() -> bool) {
    assert!(ready(), "nothing happens later");
}

/// The answer of a plugin that gives it at once, as every format here does.
fn answer_now<T>(reply: &mut Reply<T>) -> Result<T, Error> {
    reply.try_wait().map_err(|error| match error {
        TryWaitError::Failed(error) => error,
        TryWaitError::Pending => panic!("no answer at once"),
    })
}

pub(crate) fn transcripts(_: &mut tutti_plugin_host::Plugin) -> Option<Vec<Saved>> {
    None
}

pub(crate) fn controller_transcripts(_: &mut tutti_plugin_host::Controller) -> Option<Vec<Saved>> {
    None
}

pub(crate) fn configure(_: &mut tutti_plugin_host::Plugin, _: &[u8]) -> bool {
    false
}

pub(crate) fn configure_controller(_: &mut tutti_plugin_host::Controller, _: &[u8]) -> bool {
    false
}

/// No view is ever made.
pub(crate) enum View {}

impl View {
    pub(crate) fn new() -> View {
        unreachable!("this platform has no Audio Units")
    }

    pub(crate) fn number(&self) -> u64 {
        match *self {}
    }

    pub(crate) fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        match *self {}
    }
}

pub(crate) fn settle<T>(reply: &mut Reply<T>) -> Result<T, Error> {
    answer_now(reply)
}

pub(crate) fn property_list(_: &[u8]) -> Vec<u8> {
    unreachable!("this platform has no Audio Units")
}

pub(crate) fn blob_of(_: &[u8]) -> Vec<u8> {
    unreachable!("this platform has no Audio Units")
}

pub(crate) fn script(_: &mut tutti_plugin_host::Plugin, _: f64) -> bool {
    false
}

pub(crate) fn script_controller(_: &mut tutti_plugin_host::Controller, _: f64) -> bool {
    false
}

pub(crate) fn pool<R>(body: impl FnOnce() -> R) -> R {
    body()
}
