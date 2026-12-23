//! A build with no format opens nothing: every file is one it cannot use, and there is no main thread to prove.

use tutti_plugin_db::FailureKind;
use tutti_plugin_scan::{Attempt, DescribeError, Sentinel};

use crate::child::{NOT_DELIVERED, write_result};

pub(crate) struct MainThread;

pub(crate) fn main_thread() -> Option<MainThread> {
    Some(MainThread)
}

pub(crate) fn describe(_: MainThread, _: &Attempt, sentinel: &Sentinel) -> Result<(), u8> {
    write_result(
        sentinel,
        &Err(DescribeError {
            kind: FailureKind::Incompatible,
            message: Some("this probe was built with no plugin format".into()),
        }),
    )?;
    sentinel.mark_unloading().map_err(|_| NOT_DELIVERED)
}
