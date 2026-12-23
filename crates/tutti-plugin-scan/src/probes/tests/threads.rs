//! Which of the parent's values cross threads.

use crate::{Finished, Prober, Probes};

fn send<T: Send>() {}
fn send_sync<T: Send + Sync>() {}

#[test]
fn the_values_that_cross_threads_are_send_and_the_ones_that_are_shared_are_sync() {
    send_sync::<Prober>();
    send::<Probes>();
    send::<Finished>();
    fn clone<T: Clone>() {}
    clone::<Prober>();
}
