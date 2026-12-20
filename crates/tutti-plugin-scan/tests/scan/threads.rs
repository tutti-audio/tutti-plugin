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

#[cfg(feature = "sentinel")]
#[test]
fn the_sentinels_handles_move_between_threads() {
    use tutti_plugin_scan::{Pending, PhaseWriter, Recovered, Sentinel, SentinelDir, Unreadable};

    fn send<T: Send>() {}
    fn sync<T: Sync>() {}
    send_sync::<SentinelDir>();
    send_sync::<PhaseWriter>();
    send_sync::<Unreadable>();
    // A sentinel is driven by one owner and handed to the thread that runs plugin code; a pending result is handed
    // from the thread that recovers to the app's.
    send::<Sentinel>();
    sync::<Sentinel>();
    send::<Pending>();
    send::<Recovered>();
}
