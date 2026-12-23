//! Which of the public types cross threads.

use tutti_plugin_scan::{CancelHandle, Limits, NotScanned, Scanned, Scanner};

fn send_sync<T: Send + Sync + Clone>() {}
fn send<T: Send>() {}

#[test]
fn the_values_that_cross_threads_are_send_and_the_ones_that_are_shared_are_sync() {
    send_sync::<Scanner>();
    send_sync::<Limits>();
    send_sync::<CancelHandle>();
    send_sync::<Scanned>();
    send_sync::<NotScanned>();
    send::<tutti_plugin_scan::Scan<'static>>();
}
