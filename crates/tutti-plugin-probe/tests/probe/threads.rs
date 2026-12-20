//! Which of the types cross threads.

use tutti_plugin_probe::{CancelHandle, ChildHandle, Limits, ProbeOutput, Prober, Probes};

fn send<T: Send>() {}
fn send_sync<T: Send + Sync>() {}

#[test]
fn the_values_that_cross_threads_are_send_and_the_ones_that_are_shared_are_sync() {
    send_sync::<Prober>();
    send_sync::<Limits>();
    send_sync::<CancelHandle>();
    send::<Probes>();
    send::<ProbeOutput>();
    send::<ChildHandle>();
    fn clone<T: Clone>() {}
    clone::<CancelHandle>();
    clone::<Prober>();
}
