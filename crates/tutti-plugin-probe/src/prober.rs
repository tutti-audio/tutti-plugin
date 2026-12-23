use std::num::NonZeroUsize;
use std::path::PathBuf;

use tutti_plugin_scan::{Policy, ScanJob, SentinelDir};

use crate::{CancelHandle, Limits, ProbeOutput, Probes};

/// The probe parent: what is needed to run the child, as `std::process::Command` is a value you configure and then
/// run. Nothing runs until [`probe`](Prober::probe) is called or the first [`next`](Iterator::next) of a
/// [`Probes`].
#[derive(Clone, Debug)]
pub struct Prober {
    /// The program that runs as the probe.
    pub program: PathBuf,
    /// How long a probe may take.
    pub limits: Limits,
    /// Where the attempts' sentinels are kept.
    pub dir: SentinelDir,
    /// What a probe's outcome is judged by.
    pub policy: Policy,
    /// How many probes that need not run alone run at once.
    pub parallel: NonZeroUsize,
    /// What stops the probes.
    pub cancel: CancelHandle,
}

impl Prober {
    /// A prober that runs `program` over the sentinel directory `dir`, with the default limits and policy and one
    /// probe at a time.
    pub fn new(program: impl Into<PathBuf>, dir: SentinelDir) -> Prober {
        Prober {
            program: program.into(),
            limits: Limits::default(),
            dir,
            policy: Policy::default(),
            parallel: NonZeroUsize::MIN,
            cancel: CancelHandle::new(),
        }
    }

    /// Probes one file and blocks until the probe ends: the child's exit or its limit, and after a kill at most
    /// [`Limits::kill_timeout`] more.
    ///
    /// A failure to start is a [`ProbeOutput`] too, with
    /// [`NotRecorded::NotSpawned`](tutti_plugin_scan::NotRecorded::NotSpawned) as its outcome. The outcome is
    /// folded against `item.previous` alone: a suspect is not confirmed here, which is what [`probe_all`](Prober::probe_all)
    /// does.
    ///
    /// Run it on a thread of its own, never a UI thread.
    #[expect(
        clippy::missing_panics_doc,
        reason = "the expect states an invariant of `Probes`, not a condition a caller can reach"
    )]
    pub fn probe(&self, item: ScanJob) -> ProbeOutput {
        Probes::new(self, vec![item], false)
            .next()
            .expect("a `Probes` over one item yields one probe")
    }

    /// A [`Probes`] over `items`: a blocking iterator of the probes' results in the order they end. It owns the list
    /// and what it needs of `self`, and starts nothing until its first `next`.
    pub fn probe_all(&self, items: impl IntoIterator<Item = ScanJob>) -> Probes {
        Probes::new(self, items.into_iter().collect(), true)
    }
}
