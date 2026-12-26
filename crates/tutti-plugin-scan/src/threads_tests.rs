//! Every value the scanner hands out moves between threads: a `Probes`'s worker hands records to
//! the app's.

use crate::rules::Reason;
use crate::{
    Attempt, DescribeError, Evidence, Exit, NotRecorded, Outcome, Phase, Policy, ScanJob, Verdict,
};

fn send_sync<T: Send + Sync + Clone>() {}

#[test]
fn values_are_send_sync_and_clone() {
    send_sync::<Policy>();
    send_sync::<Attempt>();
    send_sync::<Evidence>();
    send_sync::<DescribeError>();
    send_sync::<Phase>();
    send_sync::<Exit>();
    send_sync::<Outcome>();
    send_sync::<Verdict>();
    send_sync::<NotRecorded>();
    send_sync::<ScanJob>();
    send_sync::<Reason>();
}

#[test]
fn the_sentinels_handles_move_between_threads() {
    use crate::sentinel::Recovered;
    use crate::sentinel::Unreadable;
    use crate::{Pending, PhaseWriter, Sentinel, SentinelDir};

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
