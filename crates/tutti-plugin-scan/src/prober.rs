use std::num::NonZeroUsize;
use std::path::PathBuf;

use crate::{CancelHandle, Limits, Policy, Probes, ScanJob, SentinelDir};

/// What is needed to run the children, as `std::process::Command` is a value you configure and then run. Nothing
/// runs until the first [`next`](Iterator::next) of a [`Probes`].
#[derive(Clone, Debug)]
pub(crate) struct Prober {
    /// The program that runs as the child.
    pub(crate) program: PathBuf,
    /// How long a child may take.
    pub(crate) limits: Limits,
    /// Where the attempts' sentinels are kept.
    pub(crate) dir: SentinelDir,
    /// What an outcome is judged by.
    pub(crate) policy: Policy,
    /// How many children that need not run alone run at once.
    pub(crate) parallel: NonZeroUsize,
    /// What stops the children.
    pub(crate) cancel: CancelHandle,
}

impl Prober {
    /// A prober that runs `program` over the sentinel directory `dir`, with the default limits and policy and one
    /// probe at a time.
    pub(crate) fn new(program: impl Into<PathBuf>, dir: SentinelDir) -> Prober {
        Prober {
            program: program.into(),
            limits: Limits::default(),
            dir,
            policy: Policy::default(),
            parallel: NonZeroUsize::MIN,
            cancel: CancelHandle::new(),
        }
    }

    /// A [`Probes`] over `items`: a blocking iterator of the children's results in the order they end. It owns the
    /// list and what it needs of `self`, and starts nothing until its first `next`.
    pub(crate) fn probe_all(&self, items: impl IntoIterator<Item = ScanJob>) -> Probes {
        Probes::new(self, items.into_iter().collect())
    }
}
