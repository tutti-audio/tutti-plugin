//! Every value the scanner hands out moves between threads: a sweep's worker hands rows to the app's.

use tutti_plugin_scan::{
    Attempt, Delivery, Ended, Finding, LeftKind, Outcome, Phase, Policy, ProbeResult, Record, Role,
    ToScan, Unrecorded, Why,
};

fn send_sync<T: Send + Sync + Clone>() {}

#[test]
fn values_are_send_sync_and_clone() {
    send_sync::<Policy>();
    send_sync::<Attempt>();
    send_sync::<ProbeResult>();
    send_sync::<Delivery>();
    send_sync::<Finding>();
    send_sync::<Phase>();
    send_sync::<Ended>();
    send_sync::<Outcome>();
    send_sync::<Record>();
    send_sync::<Unrecorded>();
    send_sync::<ToScan>();
    send_sync::<Why>();
    send_sync::<LeftKind>();
    send_sync::<Role>();
}
