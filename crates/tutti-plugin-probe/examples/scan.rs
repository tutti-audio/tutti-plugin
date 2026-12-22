//! Scans the machine's standard plugin folders, the flow of the crate's guide in one file, and prints what it found.
//!
//! ```text
//! cargo run -p tutti-plugin-probe --features clap,vst3 --example scan
//! cargo run -p tutti-plugin-probe --features clap,vst3 --example scan -- <state dir> [<probe executable>]
//! ```
//!
//! With no argument it only looks: it lists the plugin files in the standard folders and the ones a scan would probe,
//! and loads nothing. With a state directory it probes them, in child processes (loading a plugin runs its code: use
//! it on plugins you trust), keeps the database in `<state dir>/plugins.json` and the sentinels in
//! `<state dir>/sentinel`, and saves after each result, so a second run probes only what changed. It opens no window
//! and shows no system dialog, and with no plugin file found it starts no process.
//!
//! The probe executable is the `tutti-plugin-probe` binary built with the formats you scan (`cargo build -p
//! tutti-plugin-probe --features clap,vst3`); the example looks beside itself and one folder up, which is where cargo
//! puts it, unless it is given.

#[cfg(any(feature = "clap", feature = "vst3"))]
mod scan {
    use std::error::Error;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use tutti_plugin_db::{Database, DiffEntry, Status};
    use tutti_plugin_probe::{Prober, default_probe_path};
    use tutti_plugin_scan::{
        Outcome, ScanJob, SentinelDir, find_plugin_files, given_up, now, recover, role, scan_jobs,
        standard_roots,
    };

    type BoxError = Box<dyn Error>;

    /// Writes the database where the next run reads it: a temporary file beside it, synced, then renamed over it.
    fn save(db: &Database, cache: &Path) -> Result<(), BoxError> {
        let mut tmp =
            tempfile::NamedTempFile::new_in(cache.parent().ok_or("the cache has no folder")?)?;
        serde_json::to_writer(&mut tmp, db)?;
        tmp.as_file().sync_all()?;
        tmp.persist(cache)?;
        Ok(())
    }

    /// The saved database; one that is missing or does not decode is an empty one, which costs a rescan.
    fn load(cache: &Path) -> Database {
        match fs::read(cache) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                eprintln!(
                    "{} does not decode ({error}): starting empty",
                    cache.display()
                );
                Database::new()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Database::new(),
            Err(error) => {
                eprintln!(
                    "{} is unreadable ({error}): starting empty",
                    cache.display()
                );
                Database::new()
            }
        }
    }

    /// What `Pending::commit` runs: insert the row into the database, then save it.
    fn fold(db: &mut Database, outcome: &Outcome, cache: &Path) -> Result<(), BoxError> {
        if let Ok(record) = &outcome.result {
            db.insert(record.row.clone())?;
        }
        save(db, cache)
    }

    /// The probe executable: the argument, else beside this example, else where cargo puts the package's binary.
    fn probe_command(given: Option<String>) -> Result<PathBuf, BoxError> {
        if let Some(path) = given {
            return Ok(path.into());
        }
        if let Ok(path) = default_probe_path() {
            return Ok(path);
        }
        let exe = std::env::current_exe()?;
        let name = format!("tutti-plugin-probe{}", std::env::consts::EXE_SUFFIX);
        let above = exe
            .parent()
            .and_then(Path::parent)
            .map(|dir| dir.join(name));
        above.filter(|path| path.is_file()).ok_or_else(|| {
            "no tutti-plugin-probe executable: pass its path as the second argument".into()
        })
    }

    pub(super) fn main() -> Result<(), BoxError> {
        let mut args = std::env::args().skip(1);
        let state = args.next().map(PathBuf::from);
        let command = args.next();

        // The folders the formats say plugins live in, read from this process's environment.
        let roots = standard_roots();
        for root in &roots {
            println!(
                "searching {} (group {}, index {})",
                root.path.display(),
                root.group,
                root.index
            );
        }
        let result = find_plugin_files(&roots);
        for skipped in &result.skipped {
            println!("skipped {}: {:?}", skipped.path.display(), skipped.kind);
        }
        println!("{} plugin files", result.files.len());

        let cache = state.as_ref().map(|dir| dir.join("plugins.json"));
        let mut db = cache.as_deref().map_or_else(Database::new, load);

        // Attempts an earlier run left (a crash, or a result that was never saved) are adopted before anything else.
        let prober = match &state {
            Some(dir) => {
                fs::create_dir_all(dir)?;
                let sentinels = SentinelDir::open(dir.join("sentinel"))?;
                Some(Prober::new(probe_command(command)?, sentinels))
            }
            None => None,
        };
        if let (Some(prober), Some(cache)) = (&prober, &cache) {
            let recovered = recover(&prober.dir, now(), &db, &prober.policy);
            for unreadable in &recovered.unreadable {
                println!("sentinel left unread: {unreadable}");
            }
            for undeleted in &recovered.undeleted {
                println!("{undeleted}: {}", undeleted.error);
            }
            for pending in recovered.pending {
                println!(
                    "adopting an earlier attempt at {}",
                    pending.outcome().path.display()
                );
                fold(&mut db, pending.outcome(), cache)?;
                // The row is saved, so a failed deletion only leaves files for the next recovery.
                if let Err(undeleted) = pending.commit() {
                    println!("{undeleted}: {}", undeleted.error);
                }
            }
        }

        // What changed since the database was saved; what needs no process is applied now.
        let entries = db.diff(result);
        for entry in &entries {
            match entry {
                DiffEntry::Moved { file, row } => {
                    db.insert(row.moved_to(file))?;
                }
                DiffEntry::Removed(row) => {
                    db.remove(&row.file.path);
                }
                _ => {}
            }
        }
        if let Some(cache) = &cache {
            save(&db, cache)?;
        }

        let policy = prober
            .as_ref()
            .map(|prober| prober.policy.clone())
            .unwrap_or_default();
        let picked: Vec<ScanJob> = scan_jobs(&entries, &policy).collect();
        for (row, kind) in given_up(&entries, &policy) {
            println!("{} given up on: {kind}", row.file.path.display());
        }
        println!("{} to probe", picked.len());
        for item in &picked {
            println!("  {} ({:?})", item.file.path.display(), item.reason);
        }

        // Nothing to probe means nothing to start; no state directory means a look and no more.
        if let (Some(prober), Some(cache)) = (&prober, &cache)
            && !picked.is_empty()
        {
            // The iterator blocks until each probe ends; an app with a window drives it from a worker thread.
            for output in prober.probe_all(picked) {
                if let Err(why) = &output.pending.outcome().result {
                    println!(
                        "{} not recorded: {why}",
                        output.pending.outcome().path.display()
                    );
                }
                fold(&mut db, output.pending.outcome(), cache)?;
                if let Err(undeleted) = output.pending.commit() {
                    println!("{undeleted}: {}", undeleted.error);
                }
            }
        }

        println!("{} plugins in {} files", db.plugins().count(), db.len());
        for located in db.plugins() {
            println!(
                "  {} [{:?}] {}",
                located.plugin.name,
                role(located.plugin),
                located.plugin.id
            );
        }
        for row in &db {
            if let Status::Failed(failure) | Status::Suspected(failure) = &row.status {
                println!(
                    "did not scan: {} ({}, {} attempts)",
                    row.file.path.display(),
                    failure.kind,
                    failure.attempts
                );
            }
        }
        Ok(())
    }
}

#[cfg(any(feature = "clap", feature = "vst3"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    scan::main()
}

#[cfg(not(any(feature = "clap", feature = "vst3")))]
fn main() {
    println!(
        "build with --features clap and/or vst3: without a format there are no folders to search"
    );
}
