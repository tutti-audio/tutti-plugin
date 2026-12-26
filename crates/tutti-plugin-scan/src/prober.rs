use std::num::NonZeroUsize;
use std::path::PathBuf;

use crate::{
    CancelHandle, Crawl, DescribeError, Job, Limits, NotRecorded, Policy, Presets, Probes, ScanJob,
    SentinelDir,
};

/// What is needed to run the children, as `std::process::Command` is a value you configure and then
/// run. Nothing runs until the first [`next`](Iterator::next) of a [`Probes`].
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
    /// A prober that runs `program` over the sentinel directory `dir`, with the default limits and
    /// policy and one probe at a time.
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

    /// A [`Probes`] over `items`: a blocking iterator of the children's results in the order they
    /// end. It owns the list and what it needs of `self`, and starts nothing until its first
    /// `next`.
    pub(crate) fn probe_all(&self, items: impl IntoIterator<Item = ScanJob>) -> Probes {
        Probes::new(
            self,
            items
                .into_iter()
                .map(|job| Job::Scan(Box::new(job)))
                .collect(),
        )
    }

    /// Lists the presets `crawl` asks for in a child, and waits for them: the plugin's failure
    /// inside, and outside why there is no answer.
    pub(crate) fn list_presets(
        &self,
        crawl: Crawl,
    ) -> Result<Result<Presets, DescribeError>, NotRecorded> {
        let mut probes = Probes::new(self, vec![Job::ListPresets(Box::new(crawl))]);
        // It yields nothing: `next` returns once the job is over.
        let _ = probes.next();
        probes.listed.take().unwrap_or(Err(NotRecorded::ResultLost))
    }
}
