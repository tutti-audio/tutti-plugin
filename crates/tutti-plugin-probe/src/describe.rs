//! Describing with the formats that are on. A build with none has `describe_none.rs` in its place.

use tutti_plugin_scan::{Attempt, MainThreadMarker, Sentinel};

use crate::child::{NOT_DELIVERED, write_result};

/// The proof that this is the process's main thread, which the formats' modules are opened on.
pub(crate) fn main_thread() -> Option<MainThreadMarker> {
    MainThreadMarker::new()
}

/// Describes the file, delivers the result and only then unloads the module.
pub(crate) fn describe(
    main_thread: MainThreadMarker,
    attempt: &Attempt,
    sentinel: &Sentinel,
) -> Result<(), u8> {
    let loaded = tutti_plugin_scan::describe(&attempt.file, main_thread);
    write_result(sentinel, loaded.result())?;
    sentinel.mark_unloading().map_err(|_| NOT_DELIVERED)?;
    loaded.unload(main_thread);
    Ok(())
}
