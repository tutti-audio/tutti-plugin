use std::time::UNIX_EPOCH;

use tutti_plugin_db::Timestamp;

/// The wall clock as a [`Timestamp`]: the one wall-clock read in this crate.
///
/// Everything else takes a `Timestamp` as an argument, so a caller may pass its own.
pub(crate) fn now() -> Timestamp {
    // `web_time`'s clock is std's on every OS but the browser's, where std's panics.
    let since = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH);
    Timestamp::from(match since {
        Ok(after) => UNIX_EPOCH + after,
        Err(before) => UNIX_EPOCH - before.duration(),
    })
}
