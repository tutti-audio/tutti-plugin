use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::{fmt, io, thread};

use tutti_plugin_db::{Database, DiffEntry, FailureKind, Format, FoundPlugin, Skipped, Status};

use crate::{
    CancelHandle, Crawl, Folder, Limits, NotRecorded, Pending, PresetFolder, Presets, PresetsError,
    Prober, Probes, ScanJob, SentinelDir, UnreadableKind, find_plugin_files, installed_presets,
    now, recover, registered_plugins, scan_jobs, standard_folders, standard_preset_folders,
};

/// Finds the plugins installed on the computer, and keeps a [`Database`] of them up to date.
///
/// To know what is in a plugin file, it has to be opened, and a broken plugin can crash or hang. A
/// scanner therefore opens each file in a separate process. A plugin that crashes is recorded as
/// failed, and your app keeps running.
///
/// Scanning everything can take minutes. Save the database and pass it in again: the next scan then
/// opens the files that are new or have changed, and leaves out nearly all others. It does open
/// some again, such as one that crashed and may have been unlucky.
///
/// Audio Units are in no plugin file: macOS keeps a list of them. A scan of the
/// [standard folders](Self::with_standard_folders) reads it anew each time, with the `au` feature,
/// and opens none.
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
    preset_folders: Vec<PresetFolder>,
    /// Whether the system's own list of plugins is read.
    registered: bool,
}

impl Scanner {
    /// Creates a scanner that searches no folders yet. Add some with
    /// [`with_standard_folders`](Self::with_standard_folders) or
    /// [`with_folder`](Self::with_folder).
    ///
    /// `program` is the program that opens the plugins: one that calls
    /// [`run_child`](crate::run_child) when it was [started as a child](crate::started_as_child).
    /// Your own app can be that program, or the `tutti-plugin-scan` binary of this crate.
    ///
    /// `state_dir` is a folder in which the scanner remembers what it was doing, so that it can
    /// continue a scan that was interrupted. It is created if it does not exist. Use a folder that
    /// only your scanner uses, and the same one each time.
    ///
    /// # Errors
    ///
    /// The folder cannot be created or opened.
    ///
    /// # Examples
    ///
    /// See [`Scanner`]'s [examples](Scanner#examples).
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
            preset_folders: Vec::new(),
            registered: false,
        })
    }

    /// Searches the folders in which plugins are normally installed, and those in which VST 3
    /// presets are. On macOS, with the `au` feature, it also reads the system's list of Audio
    /// Units.
    ///
    /// See [`Scanner`]'s [examples](Scanner#examples).
    #[must_use]
    pub fn with_standard_folders(mut self) -> Scanner {
        self.registered = true;
        self.folders.extend(standard_folders());
        self.preset_folders.extend(standard_preset_folders());
        self
    }

    /// Also searches `folder`.
    ///
    /// If the same plugin is in several places, the one in a folder you added wins over the one in
    /// a standard folder, and a folder you added earlier wins over a later one.
    ///
    /// # Examples
    ///
    /// A folder of your own beside the standard ones, for plugins your app ships or your user
    /// points at:
    ///
    /// ```no_run
    /// use tutti_plugin_scan::Scanner;
    ///
    /// # fn example(program: &std::path::Path) -> std::io::Result<()> {
    /// let scanner = Scanner::new(program, "scan-state")?
    ///     .with_standard_folders()
    ///     .with_folder("/home/me/plugins");
    /// # let _ = scanner;
    /// # Ok(())
    /// # }
    /// ```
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

    /// Also searches `folder` for VST 3 presets, for example the folder your app saves them in.
    ///
    /// It is laid out as VST 3's own preset folders are: the presets of a plugin are the
    /// `.vstpreset` files in `folder/<company>/<plugin name>`, the two names spelled as
    /// `tutti_vst3::preset_folder_name` spells them. [`presets`](Self::presets) lists those of
    /// added folders first.
    ///
    /// A CLAP plugin says itself where its presets are, so this adds nothing for one.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_scan::Scanner;
    ///
    /// # fn example(program: &std::path::Path) -> std::io::Result<()> {
    /// // Lists, for one synth, the files in `/home/me/presets/<company>/<plugin name>`.
    /// let scanner = Scanner::new(program, "scan-state")?.with_preset_folder("/home/me/presets");
    /// # let _ = scanner;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_preset_folder(mut self, folder: impl Into<PathBuf>) -> Scanner {
        let standard = self.preset_folders.iter().position(|f| f.user || f.factory);
        let folder = PresetFolder {
            path: folder.into(),
            user: false,
            factory: false,
        };
        let at = standard.unwrap_or(self.preset_folders.len());
        self.preset_folders.insert(at, folder);
        self
    }

    /// Sets how long a plugin file may take before the scanner gives up on it, and the bounds of
    /// [`presets`](Self::presets).
    ///
    /// # Examples
    ///
    /// Giving slow plugins half a minute:
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_plugin_scan::{Limits, Scanner};
    ///
    /// # fn example(program: &std::path::Path) -> std::io::Result<()> {
    /// let limits = Limits {
    ///     timeout: Duration::from_secs(30),
    ///     ..Limits::default()
    /// };
    /// let scanner = Scanner::new(program, "scan-state")?.with_limits(limits);
    /// # let _ = scanner;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Scanner {
        self.prober.limits = limits;
        self
    }

    /// Sets how many files are opened at the same time. The default is half the number of
    /// processors.
    ///
    /// # Examples
    ///
    /// One file at a time, which leaves the most of the computer to your app:
    ///
    /// ```no_run
    /// use std::num::NonZeroUsize;
    /// use tutti_plugin_scan::Scanner;
    ///
    /// # fn example(program: &std::path::Path) -> std::io::Result<()> {
    /// let scanner = Scanner::new(program, "scan-state")?.with_parallel(NonZeroUsize::MIN);
    /// # let _ = scanner;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_parallel(mut self, files: NonZeroUsize) -> Scanner {
        self.prober.parallel = files;
        self
    }

    /// Lets `cancel` stop the scans of this scanner.
    ///
    /// See [`Scanner`]'s [examples](Scanner#examples).
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Scanner {
        self.prober.cancel = cancel;
        self
    }

    /// Returns the presets installed on this computer for a plugin of the database.
    ///
    /// It waits until the list is complete, so call it on a thread of your own, as you do
    /// [`scan`](Self::scan).
    ///
    /// A CLAP plugin says itself where its presets are and what each is, so its file is opened in a
    /// child process and asked. It has the time a file opened by itself has, [`Limits::timeout`]
    /// times [`Limits::alone_factor`]. A plugin file that holds several plugins lists the presets
    /// of all of them; you get those that name `plugin`'s id, and those that name no plugin: the
    /// file gave them without saying which of its plugins they are for, so their
    /// [`Preset::plugins`](crate::Preset::plugins) is empty.
    ///
    /// VST 3 presets are the `.vstpreset` files of this plugin's class in the folders of
    /// [`with_standard_folders`](Self::with_standard_folders) and
    /// [`with_preset_folder`](Self::with_preset_folder), below `<company>/<plugin name>`,
    /// subfolders included. The names are the plugin's vendor and name, spelled as the folders are
    /// compared: exactly. The plugin is not loaded. A plugin that gives no vendor or no name has no
    /// such folder, and so no presets.
    ///
    /// The presets of an Audio Unit are the ones it comes with. The unit is loaded in a child
    /// process and asked, in the same time.
    ///
    /// The list is bounded by [`Limits`]; [`Presets::limits_reached`] says when there is more. What
    /// could not be read is in [`Presets::skipped`]. The [`CancelHandle`] stops it.
    ///
    /// # Errors
    ///
    /// - [`PresetsError::Failed`]: the CLAP plugin or the Audio Unit crashed, took too long or
    ///   could not be opened.
    /// - [`PresetsError::NotScanned`]: it was cancelled, or the child process did not start or
    ///   answer.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_scan::Scanner;
    /// use tutti_plugin_scan::tutti_plugin_db::{Database, PluginId};
    ///
    /// # fn example(program: &std::path::Path, database: &Database) -> Result<(), Box<dyn std::error::Error>> {
    /// let scanner = Scanner::new(program, "/home/me/.cache/my-app/scan")?.with_standard_folders();
    /// let id: PluginId = "clap:com.example.synth".parse()?;
    /// let synth = database.preferred(&id).ok_or("not installed")?;
    /// for preset in scanner.presets(&synth)?.presets {
    ///     println!("{}", preset.name);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn presets(&self, plugin: &FoundPlugin<'_>) -> Result<Presets, PresetsError> {
        let limits = &self.prober.limits;
        let crawl = Crawl {
            plugin: plugin.plugin.id.clone(),
            file: plugin.record.map(|record| record.file.clone()),
            files: limits.max_preset_files,
            depth: limits.max_preset_depth,
            presets: limits.max_presets,
            bytes: limits.max_preset_bytes,
        };
        if plugin.plugin.id.format() == Format::Vst3 {
            let cancel = &self.prober.cancel;
            let found = installed_presets(&self.preset_folders, plugin.plugin, &crawl, cancel);
            if cancel.is_cancelled() {
                return Err(not_scanned(NotRecorded::Cancelled));
            }
            return found.ok_or_else(|| PresetsError::Failed {
                kind: FailureKind::Incompatible,
                message: Some("this build has no vst3 binding".to_owned()),
            });
        }
        match self.prober.list_presets(crawl) {
            Ok(Ok(presets)) => Ok(presets),
            Ok(Err(failure)) => Err(PresetsError::Failed {
                kind: failure.kind,
                message: failure.message,
            }),
            Err(why) => Err(not_scanned(why)),
        }
    }

    /// Starts a scan that brings `database` up to date.
    ///
    /// The scan is an iterator. Nothing happens until you call [`next`](Iterator::next), which
    /// waits until a file has been scanned. Use another thread than the one that draws your user
    /// interface.
    ///
    /// What a scan does not look at stays in the database: the files of folders it does not search,
    /// and the Audio Units when it does not read the system's list.
    ///
    /// To scan a file again although it has not changed, [remove](Database::remove) it from the
    /// database first.
    ///
    /// See [`Scanner`]'s [examples](Scanner#examples).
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

fn not_scanned(why: NotRecorded) -> PresetsError {
    PresetsError::NotScanned(NotScanned(why))
}

/// A scan in progress, made by [`Scanner::scan`]. It is an iterator over the steps of the scan.
///
/// Save the [`database`](Self::database) after each step, before you ask for the next one. Asking
/// for the next step tells the scan that the last one is saved. If your app stops before that, the
/// next scan puts the result into the database again in its first step.
///
/// A cancelled scan ends early, and [`remaining`](Self::remaining) says how many files it did not
/// open. Dropping a scan stops it.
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
///
/// # Examples
///
/// Showing progress:
///
/// ```
/// use tutti_plugin_scan::Scanned;
///
/// fn show(step: &Scanned) {
///     match step {
///         Scanned::Folders { files } => println!("{files} files to open"),
///         Scanned::File { path, result: Ok(status) } => println!("{}: {status:?}", path.display()),
///         Scanned::File { path, result: Err(why) } => println!("{}: {why}", path.display()),
///         _ => {}
///     }
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Scanned {
    /// The folders have been searched. This is always the first step.
    ///
    /// Files that were moved or removed are up to date in the database now, and so are the Audio
    /// Units if [`with_standard_folders`](Scanner::with_standard_folders) was called.
    Folders {
        /// How many files are going to be opened.
        files: usize,
    },
    /// A file was opened.
    ///
    /// A file that crashed or took too long may be opened again by itself, because another plugin
    /// may have caused it. Files opened by themselves come after all the others, so a plugin that
    /// hangs there does not delay the rest. You get a step each time.
    File {
        /// The path of the file.
        path: PathBuf,
        /// What the database says about the file now, or why the scan found out nothing about it.
        result: Result<Status, NotScanned>,
    },
}

/// Why a file could not be scanned, although the plugin is not to blame.
///
/// The process that was to open the file did not start, for example. The next scan tries the file
/// again.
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

    /// Returns the folders and files that could not be searched, for example because your user may
    /// not read them.
    ///
    /// The list is complete after the first step.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// Searches the folders and takes up what an earlier scan left. `None` when the scan was
    /// cancelled during the search, which then leaves the database as it was.
    fn search(&mut self) -> Option<Scanned> {
        let cancel = &self.scanner.prober.cancel;
        let result = find_plugin_files(&self.scanner.folders, &mut || cancel.is_cancelled())?;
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
        if self.scanner.registered
            && let Some(plugins) = registered_plugins()
        {
            self.database.set_registered(plugins);
        }
        let prober = &self.scanner.prober;
        let jobs: Vec<ScanJob> = scan_jobs(&entries, &prober.policy).collect();
        self.remaining = jobs.len();
        self.probes = Some(prober.probe_all(jobs));
        Some(Scanned::Folders {
            files: self.remaining,
        })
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
            return if cancelled { None } else { self.search() };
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

/// A scan that has ended stays ended: its [`CancelHandle`] stays cancelled,
/// and its files are all opened.
impl std::iter::FusedIterator for Scan<'_> {}
