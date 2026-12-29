use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::{io, thread};

use tutti_plugin_db::{Database, FailureKind, Format, FoundPlugin, PluginRecord};
use tutti_plugin_types::Reply;
use tutti_plugin_types::hosting;

use crate::{
    CancelHandle, Crawl, Folder, Limits, NotRecorded, NotScanned, PresetFolder, Presets,
    PresetsError, Prober, Scan, SentinelDir, installed_presets, standard_folders,
    standard_preset_folders,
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
/// while let Some(_step) = scan.wait_next() {
///     save(scan.database());
/// }
/// // The scan counts its last step as saved, and gives the database back.
/// drop(scan);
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
    pub(crate) prober: Prober,
    pub(crate) folders: Vec<Folder>,
    preset_folders: Vec<PresetFolder>,
    /// Whether the system's own list of plugins is read.
    pub(crate) registered: bool,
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
    /// The list is made on a thread of its own, so this returns at once: await the reply, or wait
    /// for it with [`wait`](Reply::wait). Dropping the reply does not stop the work, which ends at
    /// [the time limit](Limits::timeout) of a child or of the search of the folders; a
    /// [`CancelHandle`] stops it. A read the OS does not answer, as of a mount that is gone, holds
    /// the search past it.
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
    /// - [`PresetsError::NotScanned`]: it was cancelled, or the thread or the child process did
    ///   not start or did not answer.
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
    /// for preset in scanner.presets(&synth).wait()?.presets {
    ///     println!("{}", preset.name);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn presets(&self, plugin: &FoundPlugin<'_>) -> Reply<Presets, PresetsError> {
        if self.prober.cancel.is_cancelled() {
            return Reply::ready(Err(not_scanned(NotRecorded::Cancelled)));
        }
        // All that is needed of the plugin, by value: nothing is borrowed after this returns.
        let limits = &self.prober.limits;
        let crawl = Crawl {
            plugin: plugin.plugin.id.clone(),
            file: plugin.record.map(|record| record.file.clone()),
            files: limits.max_preset_files,
            depth: limits.max_preset_depth,
            presets: limits.max_presets,
            bytes: limits.max_preset_bytes,
        };
        let record = plugin.plugin.clone();
        let scanner = self.clone();
        let (reply_sender, reply) = hosting::channel_or(|| not_scanned(NotRecorded::ResultLost));
        let started = thread::Builder::new()
            .name("tp-presets".to_owned())
            .spawn(move || reply_sender.send(scanner.list(&record, crawl)));
        match started {
            Ok(_) => reply,
            Err(error) => {
                Reply::ready(Err(not_scanned(NotRecorded::NotSpawned(error.to_string()))))
            }
        }
    }

    /// The presets of `plugin`, on the thread that waits for them.
    fn list(&self, plugin: &PluginRecord, crawl: Crawl) -> Result<Presets, PresetsError> {
        if plugin.id.format() == Format::Vst3 {
            let cancel = &self.prober.cancel;
            // No time is too long for the clock to hold.
            let until = Instant::now().checked_add(self.prober.limits.timeout);
            let found = installed_presets(&self.preset_folders, plugin, &crawl, cancel, until);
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
    /// The [`Scan`] is a stream of steps. Nothing happens until you ask it for the first: see
    /// [`Scan`] for how to await the steps or block for them.
    ///
    /// What a scan does not look at stays in the database: the files of folders it does not search,
    /// and the Audio Units when it does not read the system's list.
    ///
    /// To scan a file again although it has not changed, [remove](Database::remove) it from the
    /// database first.
    ///
    /// See [`Scanner`]'s [examples](Scanner#examples).
    pub fn scan<'a>(&self, database: &'a mut Database) -> Scan<'a> {
        Scan::new(self.clone(), database)
    }
}

fn not_scanned(why: NotRecorded) -> PresetsError {
    PresetsError::NotScanned(NotScanned(why))
}
