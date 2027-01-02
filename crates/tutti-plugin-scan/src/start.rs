use std::error::Error;
use std::fmt;
use std::io;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;

use shared_child::SharedChild;
use tutti_plugin_db::AttemptId;
use web_time::Instant;

use crate::child::CHILD_FLAG;
use crate::probes::{Event, Job, Running};
use crate::{Attempt, Prober};

/// `CREATE_NO_WINDOW`: the child of a GUI app opens no console.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// An attempt that could not be started: the step that failed and the OS's reason.
#[derive(Debug)]
pub(crate) struct StartError {
    /// The attempt, once its input was written.
    pub(crate) attempt: Option<AttemptId>,
    step: &'static str,
    source: io::Error,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.step, self.source)
    }
}

impl Error for StartError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Writes the attempt's input and starts the probe on it, with a thread that waits for its exit.
pub(crate) fn start(
    prober: &Prober,
    job: Job,
    events: &Sender<Event>,
) -> Result<Running, StartError> {
    let alone = job.is_alone();
    let limit = if alone {
        prober.limits.alone_timeout()
    } else {
        prober.limits.timeout
    };
    let attempt = prober
        .dir
        .new_attempt(job.task(), crate::now(), alone, limit)
        .map_err(|source| StartError {
            attempt: None,
            step: "the attempt's input could not be written",
            source,
        })?;
    tracing::debug!(
        job = %job,
        alone,
        "starting a child process"
    );
    let failed = |step, source| StartError {
        attempt: Some(attempt.id),
        step,
        source,
    };

    let mut command = Command::new(&prober.program);
    command
        .arg(CHILD_FLAG)
        .arg("--dir")
        .arg(prober.dir.path())
        .arg("--id")
        .arg(attempt.id.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // Its own process group: a Ctrl-C in the app's terminal reaches the app, not the probes, so it is never read
    // as an interruption of a plugin.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    // macOS marks a socket or a pipe not to be inherited a moment after it makes it: without this a
    // probe started meanwhile would hold an end of a plugin server's channel for as long as it runs.
    #[cfg(target_os = "macos")]
    tutti_ipc_shm::pass_nothing_on(&mut command);
    let child = SharedChild::spawn(&mut command)
        .map(Arc::new)
        .map_err(|source| {
            // No process ever had the attempt: its input is nobody's evidence.
            // Best effort: what stays is an orphan a later recovery deletes.
            if let Err(error) = prober.dir.remove_attempt(&attempt) {
                tracing::debug!(
                    attempt = %attempt.id,
                    %error,
                    "the files of an unstarted attempt were not deleted"
                );
            }
            failed("the probe could not be started", source)
        })?;
    // The pipe's write end is the child's proof that its parent lives: it closes when this value drops.
    let stdin = child.take_stdin();
    let waiter = spawn_waiter(&attempt, &child, events).map_err(|source| {
        // The child may have locked its attempt and marked `loading` by now: the marker says the parent ended it,
        // so no recovery reads the kill as the plugin's.
        let _ = prober.dir.mark_cancelled(attempt.id);
        let _ = child.kill();
        let _ = child.wait();
        failed(
            "the thread that waits for the probe could not be started",
            source,
        )
    })?;
    Ok(Running {
        attempt,
        job,
        child,
        stdin,
        waiter,
        started: Instant::now(),
        killed: None,
    })
}

/// The thread that blocks on the child's exit and reports it.
fn spawn_waiter(
    attempt: &Attempt,
    child: &Arc<SharedChild>,
    events: &Sender<Event>,
) -> io::Result<thread::JoinHandle<()>> {
    let id = attempt.id;
    let child = Arc::clone(child);
    let events = events.clone();
    let name = format!("tp-wait-{}", &id.to_string()[..8]);
    thread::Builder::new().name(name).spawn(move || {
        let status = child.wait();
        // The `Probes` may be gone: nobody is left to tell.
        let _ = events.send(Event::Exited(id, status));
    })
}
