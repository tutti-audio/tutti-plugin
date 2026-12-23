use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::{fmt, io, thread};

use tutti_plugin_db::{Database, DiffEntry, Skipped, Status};

use crate::{
    CancelHandle, Folder, Limits, NotRecorded, Pending, Prober, Probes, ScanJob, SentinelDir,
    UnreadableKind, find_plugin_files, now, recover, scan_jobs, standard_folders,
};

/// Finds the plugins installed on the computer, and keeps a [`Database`] of them up to date.
///
/// To know what is in a plugin file, it has to be opened, and a broken plugin can crash or hang. A scanner therefore
/// opens each file in a separate process. A plugin that crashes is recorded as failed, and your app keeps running.
///
/// Scanning everything can take minutes. Save the database and pass it in again: the next scan then opens the files
/// that are new or have changed, and leaves out nearly all others. It does open some again, such as one that crashed
/// and may have been unlucky.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_scan::tutti_plugin_db::Database;
/// use tutti_plugin_scan::Scanner;
///
/// # fn save(_: &Database) {}
/// # fn example(program: &std::path::Path, mut database: Database) -> Result<(), Box<dyn std::error::Error>> {
/// let scanner = Scanner::new(program, "/home/me/.cache/my-app/scan")?.with_standard_folders();
/// let mut scan = scanner.scan(&mut database);
/// while let Some(_step) = scan.next() {
///     save(scan.database());
/// }
///
/// for found in database.plugins() {
///     println!("{}", found.plugin.name);
/// }
/// # Ok(())
/// # }
/// ```
///
/// Scan on another thread, and let your user cancel:
///
/// ```no_run
/// use tutti_plugin_scan::tutti_plugin_db::Database;
/// use tutti_plugin_scan::{CancelHandle, Scanner};
///
/// # fn example(program: &std::path::Path, mut database: Database) -> Result<(), Box<dyn std::error::Error>> {
/// let cancel = CancelHandle::new();
/// let scanner = Scanner::new(program, "/home/me/.cache/my-app/scan")?
///     .with_standard_folders()
///     .with_cancel(cancel.clone());
///
/// let worker = std::thread::spawn(move || {
///     for step in scanner.scan(&mut database) {
///         println!("{step:?}");
///     }
///     database
/// });
///
/// // When the user clicks "Cancel":
/// cancel.cancel();
/// let database = worker.join().unwrap();
/// # let _ = database;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct Scanner {
    prober: Prober,
    folders: Vec<Folder>,
}

impl Scanner {
    /// Creates a scanner that searches no folders yet. Add some with
    /// [`with_standard_folders`](Self::with_standard_folders) or [`with_folder`](Self::with_folder).
    ///
    /// `program` is the program that opens the plugins: one that calls [`run_child`](crate::run_child) when it was
    /// [started as a child](crate::started_as_child). Your own app can be that program, or the `tutti-plugin-scan`
    /// binary of this crate.
    ///
    /// `state_dir` is a folder in which the scanner remembers what it was doing, so that it can continue a scan that
    /// was interrupted. It is created if it does not exist. Use a folder that only your scanner uses, and the same one
    /// each time.
    ///
    /// # Errors
    ///
    /// The folder cannot be created or opened.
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

    /// Searches the folders in which plugins are normally installed.
    #[must_use]
    pub fn with_standard_folders(mut self) -> Scanner {
        self.folders.extend(standard_folders());
        self
    }

    /// Also searches `folder`.
    ///
    /// If the same plugin is in several places, the one in a folder you added wins over the one in a standard folder,
    /// and a folder you added earlier wins over a later one.
    #[must_use]
    pub fn with_folder(mut self, folder: impl Into<PathBuf>) -> Scanner {
        let index = u16::try_from(self.folders.len()).unwrap_or(u16::MAX);
        self.folders.push(Folder {
            path: folder.into(),
            index,
            ..Folder::default()
        });
        self
    }

    /// Sets how long a plugin file may take before the scanner gives up on it.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Scanner {
        self.prober.limits = limits;
        self
    }

    /// Sets how many files are opened at the same time. The default is half the number of processors.
    #[must_use]
    pub fn with_parallel(mut self, files: NonZeroUsize) -> Scanner {
        self.prober.parallel = files;
        self
    }

    /// Lets `cancel` stop the scans of this scanner.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Scanner {
        self.prober.cancel = cancel;
        self
    }

    /// Starts a scan that brings `database` up to date.
    ///
    /// The scan is an iterator. Nothing happens until you call [`next`](Iterator::next), which waits until a file has
    /// been scanned. Use another thread than the one that draws your user interface.
    ///
    /// To scan a file again although it has not changed, [remove](Database::remove) it from the database first.
    pub fn scan<'a>(&self, database: &'a mut Database) -> Scan<'a> {
        Scan {
            scanner: self.clone(),
            database,
            probes: None,
            unsaved: Vec::new(),
            skipped: Vec::new(),
            remaining: 0,
        }
    }
}

/// A scan in progress, made by [`Scanner::scan`]. It is an iterator over the steps of the scan.
///
/// Save the [`database`](Self::database) after each step, before you ask for the next one. Asking for the next step
/// tells the scan that the last one is saved. If your app stops before that, the next scan puts the result into the
/// database again in its first step.
///
/// A cancelled scan ends early, and [`remaining`](Self::remaining) says how many files it did not open. Dropping a scan stops it.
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
    remaining: usize,
}

/// One step of a [`Scan`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Scanned {
    /// The folders have been searched. This is always the first step.
    ///
    /// Files that were moved or removed are up to date in the database now.
    Folders {
        /// How many files are going to be opened.
        files: usize,
    },
    /// A file was opened.
    ///
    /// A file that crashed or took too long may be opened again by itself, because another plugin may have caused it.
    /// You get a step each time.
    File {
        /// The path of the file.
        path: PathBuf,
        /// What the database says about the file now, or why the scan found out nothing about it.
        result: Result<Status, NotScanned>,
    },
}

/// Why a file could not be scanned, although the plugin is not to blame.
///
/// The process that was to open the file did not start, for example. The next scan tries the file again.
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
    /// Returns the database as it is after the last step.
    pub fn database(&self) -> &Database {
        self.database
    }

    /// Returns how many files still have to be opened.
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    /// Returns the folders and files that could not be searched, for example because your user may not read them.
    ///
    /// The list is complete after the first step.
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
                DiffEntry::Moved { file, record } => {
                    // A record of the database's with another path is as valid as it was.
                    let _ = self.database.insert(record.moved_to(file));
                }
                DiffEntry::Removed(record) => {
                    self.database.remove(&record.file.path);
                }
                _ => {}
            }
        }
        let prober = &self.scanner.prober;
        let jobs: Vec<ScanJob> = scan_jobs(&entries, &prober.policy).collect();
        self.remaining = jobs.len();
        self.probes = Some(prober.probe_all(jobs));
        Scanned::Folders {
            files: self.remaining,
        }
    }

    /// Puts what `pending` says in the database.
    fn fold(&mut self, pending: Pending) {
        if let Ok(verdict) = &pending.outcome().result {
            // A record the scan made is valid.
            let _ = self.database.insert(verdict.record.clone());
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
            tracing::debug!(
                path = %output.pending.outcome().path.display(),
                exit = ?output.exit,
                "a scan child ended"
            );
            if output.pending.outcome().result != Err(NotRecorded::Cancelled) {
                break output;
            }
            // Nothing was learned, so there is nothing to save first.
            let _ = output.pending.commit();
        };
        let outcome = output.pending.outcome();
        let path = outcome.path.clone();
        let again = matches!(&outcome.result, Ok(verdict) if verdict.retry_alone);
        let result = match &outcome.result {
            Ok(verdict) => Ok(verdict.record.status.clone()),
            Err(why) => Err(NotScanned(why.clone())),
        };
        if !again {
            self.remaining = self.remaining.saturating_sub(1);
        }
        self.fold(output.pending);
        Some(Scanned::File { path, result })
    }
}
