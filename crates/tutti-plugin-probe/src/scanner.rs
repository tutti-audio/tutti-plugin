use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::{fmt, io, thread};

use tutti_plugin_db::{Database, DiffEntry, Skipped, Status};
use tutti_plugin_scan::{
    NotRecorded, Pending, Root, ScanJob, SentinelDir, UnreadableKind, find_plugin_files, now,
    recover, scan_jobs, standard_roots,
};

use crate::{CancelHandle, Limits, Prober, Probes};

/// Keeps a [`Database`] of the machine's plugins up to date.
///
/// Every plugin file that is new or changed is opened in a child process, so a plugin that crashes or hangs costs its
/// child and is recorded as failed, not the app. A plugin whose file did not change is not opened again.
///
/// ```no_run
/// use tutti_plugin_db::Database;
/// use tutti_plugin_probe::{CancelHandle, Scanner};
///
/// # fn run(program: &std::path::Path, mut database: Database) -> Result<(), Box<dyn std::error::Error>> {
/// let cancel = CancelHandle::new();
/// let scanner = Scanner::new(program, "/var/tmp/my-app/scan")?
///     .with_standard_folders()
///     .with_cancel(cancel.clone()); // the UI keeps `cancel`
/// let worker = std::thread::spawn(move || {
///     let mut scan = scanner.scan(&mut database);
///     while let Some(_step) = scan.next() {
///         let _save_this = scan.database();
///     }
///     drop(scan);
///     database
/// });
/// # drop((cancel, worker));
/// # Ok(()) }
/// ```
#[derive(Clone, Debug)]
pub struct Scanner {
    prober: Prober,
    folders: Vec<Root>,
}

impl Scanner {
    /// A scanner of no folder yet, that runs `program` for each file.
    ///
    /// `state_dir` is a folder of the app's own, made if there is none, where a scan notes what it is doing. A scan
    /// that is cut short is taken up from there by the next one.
    ///
    /// # Errors
    ///
    /// The folder could not be made or opened.
    pub fn new(program: impl AsRef<Path>, state_dir: impl AsRef<Path>) -> io::Result<Scanner> {
        std::fs::create_dir_all(&state_dir)?;
        let dir = SentinelDir::open(state_dir.as_ref()).map_err(io::Error::other)?;
        let mut prober = Prober::new(program.as_ref(), dir);
        // Half the processors: the app and its audio have the others.
        let processors = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        prober.parallel = NonZeroUsize::new(processors / 2).unwrap_or(NonZeroUsize::MIN);
        Ok(Scanner {
            prober,
            folders: Vec::new(),
        })
    }

    /// Searches the folders the formats install plugins in.
    #[must_use]
    pub fn with_standard_folders(mut self) -> Scanner {
        self.folders.extend(standard_roots());
        self
    }

    /// Searches `folder` too, whatever is in it: a plugin found here is preferred to the same one in a standard folder,
    /// and one in an earlier folder to one in a later.
    #[must_use]
    pub fn with_folder(mut self, folder: impl Into<PathBuf>) -> Scanner {
        let index = u16::try_from(self.folders.len()).unwrap_or(u16::MAX);
        self.folders.push(Root {
            path: folder.into(),
            index,
            ..Root::default()
        });
        self
    }

    /// Gives each plugin file at most these times.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Scanner {
        self.prober.limits = limits;
        self
    }

    /// Opens at most `files` files at once. The default is half the processors.
    #[must_use]
    pub fn with_parallel(mut self, files: NonZeroUsize) -> Scanner {
        self.prober.parallel = files;
        self
    }

    /// Lets `cancel` stop the scanner's scans.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Scanner {
        self.prober.cancel = cancel;
        self
    }

    /// Brings `database` up to date, a step at a time. Nothing runs before the first [`next`](Iterator::next), and
    /// each blocks until its step is done: scan on a thread of its own.
    ///
    /// To scan a file again that has not changed, [remove](Database::remove) its row first.
    pub fn scan<'a>(&self, database: &'a mut Database) -> Scan<'a> {
        Scan {
            scanner: self.clone(),
            database,
            probes: None,
            unsaved: Vec::new(),
            skipped: Vec::new(),
            left: 0,
        }
    }
}

/// A running scan: an iterator of its steps.
///
/// After each step the database has changed: save [`database`](Self::database), then ask for the next. Asking for the
/// next step is what says the last one is saved, so an app that stops in between loses nothing: the next scan has the
/// step again. A cancelled scan ends with no step for the files it did not come to, which [`left`](Self::left) counts.
/// Dropping a scan ends the children it started.
#[derive(Debug)]
#[must_use = "a scan does nothing until it is iterated"]
pub struct Scan<'a> {
    scanner: Scanner,
    database: &'a mut Database,
    /// `None` until the folders are searched.
    probes: Option<Probes>,
    /// What the last step put in the database.
    unsaved: Vec<Pending>,
    skipped: Vec<Skipped>,
    left: usize,
}

/// One step of a [`Scan`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Scanned {
    /// The folders were searched: moved and removed files are up to date, and `files` are to be opened. It is the first
    /// step of a scan.
    Folders {
        /// How many files are to be opened.
        files: usize,
    },
    /// A file was opened. One that crashed while others were open is opened again by itself before it is blamed, and has
    /// a second step.
    File {
        /// The file.
        path: PathBuf,
        /// What the file's row says now, or why the scan learned nothing of it.
        result: Result<Status, NotScanned>,
    },
}

/// Why a scan learned nothing of a file: its child did not start, or left nothing that could be read or used. The next
/// scan opens the file again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotScanned(NotRecorded);

impl fmt::Display for NotScanned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for NotScanned {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

impl Scan<'_> {
    /// The database as of the last step.
    pub fn database(&self) -> &Database {
        self.database
    }

    /// How many files are left to open.
    pub fn left(&self) -> usize {
        self.left
    }

    /// The folders and files the search could not read, known from the first step on.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// Searches the folders and takes up what an earlier scan left.
    fn search(&mut self) -> Scanned {
        let prober = &self.scanner.prober;
        let recovered = recover(&prober.dir, now(), self.database, &prober.policy);
        for pending in recovered.pending {
            self.fold(pending);
        }
        for unreadable in recovered.unreadable {
            // Left by another build of the app, or cut by a power loss: it says nothing of a plugin, now or later.
            if matches!(
                unreadable.kind,
                UnreadableKind::Input(_) | UnreadableKind::State
            ) {
                let _ = self.scanner.prober.dir.remove_unreadable(&unreadable);
            }
        }
        let result = find_plugin_files(&self.scanner.folders);
        self.skipped.clone_from(&result.skipped);
        let entries = result.diff(self.database);
        for entry in &entries {
            match entry {
                DiffEntry::Moved { file, row } => {
                    // A row of the database's with another path is as valid as it was.
                    let _ = self.database.insert(row.moved_to(file));
                }
                DiffEntry::Removed(row) => {
                    self.database.remove(&row.file.path);
                }
                _ => {}
            }
        }
        let prober = &self.scanner.prober;
        let jobs: Vec<ScanJob> = scan_jobs(&entries, &prober.policy).collect();
        self.left = jobs.len();
        self.probes = Some(prober.probe_all(jobs));
        Scanned::Folders { files: self.left }
    }

    /// Puts what `pending` says in the database.
    fn fold(&mut self, pending: Pending) {
        if let Ok(record) = &pending.outcome().result {
            // A row the scan made is valid.
            let _ = self.database.insert(record.row.clone());
        }
        self.unsaved.push(pending);
    }
}

impl Iterator for Scan<'_> {
    type Item = Scanned;

    fn next(&mut self) -> Option<Scanned> {
        for saved in self.unsaved.drain(..) {
            // Files that cannot be deleted are read again by the next scan, which then changes nothing.
            let _ = saved.commit();
        }
        let Some(probes) = &mut self.probes else {
            let cancelled = self.scanner.prober.cancel.is_cancelled();
            return (!cancelled).then(|| self.search());
        };
        let output = loop {
            let output = probes.next()?;
            if output.pending.outcome().result != Err(NotRecorded::Cancelled) {
                break output;
            }
            // Nothing was learned, so there is nothing to save first.
            let _ = output.pending.commit();
        };
        let outcome = output.pending.outcome();
        let path = outcome.path.clone();
        let again = matches!(&outcome.result, Ok(record) if record.retry_alone);
        let result = match &outcome.result {
            Ok(record) => Ok(record.row.status.clone()),
            Err(why) => Err(NotScanned(why.clone())),
        };
        if !again {
            self.left = self.left.saturating_sub(1);
        }
        self.fold(output.pending);
        Some(Scanned::File { path, result })
    }
}
