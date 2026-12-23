//! Fixtures and drivers the tests share.

use std::fs::{self, File};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use std::collections::BTreeMap;
use tempfile::TempDir;

use tutti_plugin_db::{
    AttemptId, Database, FileRecord, FileStamp, Fingerprint, Format, PluginFile, SearchFolder,
    Timestamp,
};
use tutti_plugin_probe::{Limits, ProbeOutput, Prober};
use tutti_plugin_scan::{Attempt, Outcome, Reason, ScanJob, SentinelDir, Verdict};

/// The probe executable cargo built for these tests.
pub(crate) const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-probe");

/// A bound on waiting for an event that must happen: it only guards a hang, and no test asserts that it is quick.
pub(crate) const HANG_GUARD: Duration = Duration::from_secs(120);

/// A temporary folder with a sentinel directory in it and a prober over it.
pub(crate) struct Fixture {
    pub(crate) folder: TempDir,
    pub(crate) dir: SentinelDir,
    pub(crate) prober: Prober,
}

pub(crate) fn fixture() -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    let dir = SentinelDir::open(folder.path().join("sentinel")).unwrap();
    let mut prober = Prober::new(CHILD, dir.clone());
    // A probe of a plugin that loads takes however long a loaded machine takes: the limit is for a hang.
    prober.limits = Limits {
        timeout: HANG_GUARD,
        alone_factor: NonZeroU32::new(1).unwrap(),
        kill_timeout: Duration::from_secs(30),
    };
    Fixture {
        folder,
        dir,
        prober,
    }
}

impl Fixture {
    /// The prober with a limit short enough for a plugin that hangs to meet it, and as much room alone as the
    /// factor gives.
    pub(crate) fn limited(&mut self, timeout: Duration, alone_factor: u32) {
        self.prober.limits.timeout = timeout;
        self.prober.limits.alone_factor = NonZeroU32::new(alone_factor).unwrap();
    }

    pub(crate) fn parallel(&mut self, parallel: usize) {
        self.prober.parallel = NonZeroUsize::new(parallel).unwrap();
    }

    /// A path in the test's folder.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// The extensions of the sentinel directory's files, sorted.
    pub(crate) fn extensions(&self) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                name.split_once('.')
                    .map_or(name.clone(), |(_, ext)| ext.to_owned())
            })
            .collect();
        found.sort();
        found
    }

    /// The attempts that have a file of this extension in the sentinel directory.
    pub(crate) fn attempts_with(&self, extension: &str) -> Vec<AttemptId> {
        attempts_with(&self.dir, extension)
    }

    /// Whether the lock of `id` is free: nobody holds it, or it is gone.
    pub(crate) fn lock_is_free(&self, id: AttemptId) -> bool {
        !lock_is_held(&self.dir, id)
    }
}

/// The attempts that have a file of this extension in the sentinel directory.
pub(crate) fn attempts_with(dir: &SentinelDir, extension: &str) -> Vec<AttemptId> {
    let mut found: Vec<AttemptId> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let (id, ext) = name.split_once('.')?;
            (ext == extension).then(|| id.parse().unwrap())
        })
        .collect();
    found.sort();
    found
}

/// The attempts whose input is in the sentinel directory, read back.
pub(crate) fn attempts(dir: &SentinelDir) -> Vec<Attempt> {
    attempts_with(dir, "input")
        .into_iter()
        .filter_map(|id| dir.read_attempt(id).ok())
        .collect()
}

/// Whether some process holds the lock of `id`.
pub(crate) fn lock_is_held(dir: &SentinelDir, id: AttemptId) -> bool {
    match File::options()
        .read(true)
        .write(true)
        .open(dir.path().join(format!("{id}.lock")))
    {
        Ok(lock) => lock.try_lock().is_err(),
        Err(_) => false,
    }
}

/// The limit a probe of a fault plugin in `mode` gets: a mode that hangs meets a short one, and every mode that
/// completes gets the hang guard, so a slow machine never turns one into a timeout.
pub(crate) fn limit_for(mode: &str) -> Duration {
    if mode.starts_with("hang") {
        Duration::from_secs(5)
    } else {
        HANG_GUARD
    }
}

/// Waits until `ready` holds. The event is a file the test or a child makes, so the polls are a millisecond apart.
pub(crate) fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < HANG_GUARD, "waited for {what} for ever");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(any(feature = "clap", feature = "vst3"))]
mod plugins {
    use std::path::Path;

    use super::*;

    /// The formats this build opens.
    pub(crate) fn formats() -> Vec<Format> {
        let mut formats = Vec::new();
        if cfg!(feature = "clap") {
            formats.push(Format::Clap);
        }
        if cfg!(feature = "vst3") {
            formats.push(Format::Vst3);
        }
        formats
    }

    /// A plugin file in a tree, and the sidecar that scripts the fault plugin when it is one.
    #[derive(Clone, Debug)]
    pub(crate) struct Plugin {
        pub(crate) file: PluginFile,
        sidecar: PathBuf,
    }

    impl Plugin {
        /// Scripts the plugin: what it does the next time a probe loads it.
        pub(crate) fn mode(&self, text: &str) {
            fs::write(&self.sidecar, text).unwrap();
        }

        /// Replaces the plugin's module with the format's own test plugin: the file an app finds changed.
        pub(crate) fn become_test_plugin(&self) {
            let library = match self.file.format {
                Format::Clap => library("tutti_clap_test_plugin"),
                _ => library("tutti_vst3_test_plugin"),
            };
            let sidecar = self.sidecar.to_str().unwrap();
            let module = sidecar.strip_suffix(".fault").unwrap();
            // A new file, as an installer makes: macOS kills a process that loads a signed library whose file was
            // written over after another had loaded it.
            fs::remove_file(module).unwrap();
            fs::copy(library, module).unwrap();
        }

        /// Deletes the plugin file, as an uninstaller does.
        pub(crate) fn remove(&self) {
            if self.file.path.is_dir() {
                fs::remove_dir_all(&self.file.path).unwrap();
            } else {
                fs::remove_file(&self.file.path).unwrap();
            }
        }

        /// The plugin as a file to probe, to run among others.
        pub(crate) fn item(&self) -> ScanJob {
            self.item_in(false)
        }

        pub(crate) fn item_in(&self, alone: bool) -> ScanJob {
            ScanJob {
                file: self.file.clone(),
                reason: Reason::New,
                previous: None,
                alone,
            }
        }
    }

    /// Fault plugins and the format bindings' test plugins, copied into a folder of the test's own.
    pub(crate) struct Tree {
        folder: PathBuf,
    }

    impl Tree {
        pub(crate) fn new(folder: impl Into<PathBuf>) -> Tree {
            Tree {
                folder: folder.into(),
            }
        }

        /// The fault plugin in `format`, named `name` and scripted by `mode`.
        pub(crate) fn fault(&self, format: Format, name: &str, mode: &str) -> Plugin {
            let plugin = self.copy(format, name, &library("tutti_fault_plugin"));
            plugin.mode(mode);
            plugin
        }

        /// The format's own test plugin, named `name`.
        pub(crate) fn test_plugin(&self, format: Format, name: &str) -> Plugin {
            let library = match format {
                Format::Clap => library("tutti_clap_test_plugin"),
                _ => library("tutti_vst3_test_plugin"),
            };
            self.copy(format, name, &library)
        }

        /// A copy of `library` as a plugin file of `format`.
        fn copy(&self, format: Format, name: &str, library: &Path) -> Plugin {
            let (path, module) = match format {
                // On macOS a CLAP plugin is a bundle too, whose plist names the executable: a plain file there is
                // not a module, and a search does not take it.
                Format::Clap if cfg!(target_os = "macos") => {
                    let bundle = self.folder.join(format!("{name}.clap"));
                    let module = bundle.join("Contents").join("MacOS").join(name);
                    write_info_plist(&bundle, name);
                    (bundle, module)
                }
                Format::Clap => {
                    let path = self.folder.join(format!("{name}.clap"));
                    (path.clone(), path)
                }
                _ => {
                    let bundle = self.folder.join(format!("{name}.vst3"));
                    let module = vst3_module(&bundle, name);
                    write_info_plist(&bundle, name);
                    (bundle, module)
                }
            };
            fs::create_dir_all(module.parent().unwrap()).unwrap();
            fs::copy(library, &module).unwrap();
            let file = tutti_plugin_scan::plugin_file_at(&path, format).unwrap();
            let mut sidecar = module.into_os_string();
            sidecar.push(".fault");
            Plugin {
                file,
                sidecar: sidecar.into(),
            }
        }
    }

    /// The file the OS loader opens in a VST 3 bundle on this OS, whose module is named `stem`.
    fn vst3_module(bundle: &Path, stem: &str) -> PathBuf {
        let arch = std::env::consts::ARCH;
        let contents = bundle.join("Contents");
        if cfg!(target_os = "macos") {
            contents.join("MacOS").join(stem)
        } else if cfg!(windows) {
            let folder = if arch == "aarch64" { "arm64" } else { arch };
            contents
                .join(format!("{folder}-win"))
                .join(format!("{stem}.vst3"))
        } else {
            contents
                .join(format!("{arch}-linux"))
                .join(format!("{stem}.so"))
        }
    }

    /// The plist the OS's bundle reader needs on macOS (a CLAP or VST 3 bundle), which names the executable.
    fn write_info_plist(bundle: &Path, stem: &str) {
        if cfg!(target_os = "macos") {
            fs::create_dir_all(bundle.join("Contents")).unwrap();
            fs::write(
                bundle.join("Contents").join("Info.plist"),
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
                     <key>CFBundleExecutable</key><string>{stem}</string>\n\
                     <key>CFBundleIdentifier</key><string>invalid.tutti.test</string>\n\
                     <key>CFBundlePackageType</key><string>BNDL</string>\n</dict></plist>\n"
                ),
            )
            .unwrap();
        }
    }

    /// The library of the crate `name`, in the profile directory above the test's executable.
    fn library(name: &str) -> PathBuf {
        let file = format!(
            "{}{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let exe = std::env::current_exe().unwrap();
        exe.ancestors()
            .skip(1)
            .map(|dir| dir.join(&file))
            .find(|path| path.is_file())
            .unwrap_or_else(|| {
                panic!(
                    "{file} is not above {}: build the test plugins first (see `tests/probe/main.rs`)",
                    exe.display()
                )
            })
    }
}
#[cfg(any(feature = "clap", feature = "vst3"))]
pub(crate) use plugins::*;

/// A plugin file that is not on disk: what a probe that opens nothing is given.
pub(crate) fn fake(name: &str) -> PluginFile {
    let path = if cfg!(windows) {
        PathBuf::from(format!("C:\\fake\\{name}.clap"))
    } else {
        PathBuf::from(format!("/fake/{name}.clap"))
    };
    PluginFile {
        load_path: path.clone(),
        format: Format::Clap,
        folder: SearchFolder {
            path: path.parent().unwrap().to_owned(),
            group: 1,
            index: 1,
        },
        fingerprint: Fingerprint {
            scheme: 1,
            module: FileStamp {
                size: 4096,
                modified: Some(Timestamp {
                    secs: 1_000,
                    nanos: 0,
                }),
                changed: Some(Timestamp {
                    secs: 2_000,
                    nanos: 0,
                }),
                identity: Some(77),
            },
            companions: BTreeMap::new(),
        },
        path,
    }
}

/// A file to probe that is not on disk.
pub(crate) fn fake_item(name: &str) -> ScanJob {
    ScanJob {
        file: fake(name),
        reason: Reason::New,
        previous: None,
        alone: false,
    }
}

/// What a result folded into the database: the record, and whether it asked for a confirming probe.
pub(crate) fn recorded(outcome: &Outcome) -> (&FileRecord, bool) {
    match &outcome.result {
        Ok(Verdict {
            record,
            retry_alone,
        }) => (record, *retry_alone),
        other => panic!("no record was recorded: {other:?}"),
    }
}

/// Runs the `Probes` to its end, applying each result to the database and committing it, as an app does.
pub(crate) fn run_all(prober: &Prober, items: Vec<ScanJob>) -> (Database, Vec<Outcome>) {
    let mut database = Database::new();
    let observations = run_all_into(&mut database, prober.probe_all(items));
    (database, observations)
}

/// Applies and commits what `probes` yields.
pub(crate) fn run_all_into(
    database: &mut Database,
    probes: impl Iterator<Item = ProbeOutput>,
) -> Vec<Outcome> {
    probes.map(|output| commit(database, output)).collect()
}

/// Applies one result to the database and commits it.
pub(crate) fn commit(database: &mut Database, output: ProbeOutput) -> Outcome {
    let outcome = output.pending.outcome().clone();
    if let Ok(verdict) = &outcome.result {
        database.insert(verdict.record.clone()).unwrap();
    }
    output.pending.commit().unwrap();
    outcome
}
