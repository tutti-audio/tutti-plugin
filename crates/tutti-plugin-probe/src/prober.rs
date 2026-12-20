use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use tutti_plugin_scan::{Policy, ScanJob, SentinelDir};

use crate::{Limits, ProbeOutput, Probes};

/// The probe parent: what is needed to run the child, as `std::process::Command` is a value you configure and then
/// run. Nothing runs until [`probe`](Prober::probe) is called or the first [`next`](Iterator::next) of a
/// [`Probes`].
#[derive(Clone, Debug)]
pub struct Prober {
    /// The probe executable: [`default_probe_path`], or any path.
    pub command: PathBuf,
    /// How long a probe may take.
    pub limits: Limits,
    /// Where the attempts' sentinels are kept.
    pub dir: SentinelDir,
    /// What a probe's outcome is judged by.
    pub policy: Policy,
    /// How many probes that need not run alone run at once.
    pub parallel: NonZeroUsize,
}

impl Prober {
    /// A prober that runs `command` over the sentinel directory `dir`, with the default limits and policy and one
    /// probe at a time.
    pub fn new(command: impl Into<PathBuf>, dir: SentinelDir) -> Prober {
        Prober {
            command: command.into(),
            limits: Limits::default(),
            dir,
            policy: Policy::default(),
            parallel: NonZeroUsize::MIN,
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

/// The probe executable next to the running executable: `tutti-plugin-probe`, with the OS's executable suffix.
///
/// It looks nowhere else, never on `PATH` and never in an environment variable: running a binary a stranger put on
/// `PATH` to open plugins is the one search a scanner should not make. [`Prober::new`] takes any path.
///
/// # Errors
///
/// The running executable's path is unknown, or there is no file by that name beside it
/// ([`io::ErrorKind::NotFound`]).
pub fn default_probe_path() -> io::Result<PathBuf> {
    in_folder_of(&std::env::current_exe()?)
}

/// The probe executable in the folder of `exe`.
fn in_folder_of(exe: &Path) -> io::Result<PathBuf> {
    let name = format!("tutti-plugin-probe{}", std::env::consts::EXE_SUFFIX);
    let command = exe.with_file_name(name);
    if command.is_file() {
        Ok(command)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no {} beside {}", command.display(), exe.display()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_is_found_beside_the_given_executable_and_nowhere_else() {
        let folder = tempfile::tempdir().unwrap();
        let exe = folder.path().join("app");
        assert_eq!(
            in_folder_of(&exe).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let probe = folder.path().join(format!(
            "tutti-plugin-probe{}",
            std::env::consts::EXE_SUFFIX
        ));
        std::fs::write(&probe, b"").unwrap();
        assert_eq!(in_folder_of(&exe).unwrap(), probe);
    }
}
