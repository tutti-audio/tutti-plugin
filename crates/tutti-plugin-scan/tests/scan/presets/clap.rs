//! A CLAP plugin's presets, from `preset-discovery.h`.

use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use tempfile::TempDir;
use tutti_plugin_scan::tutti_plugin_db::{Crash, Database, FailureKind, Format, PluginId};
use tutti_plugin_scan::tutti_plugin_types::{PresetLocation, WaitTimeoutError, hosting};
use tutti_plugin_scan::{
    CancelHandle, Limits, Preset, PresetLimit, Presets, PresetsError, Scanner,
};

use super::write;
use crate::tree::{HANG_GUARD, Plugin, Tree, until};

const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-scan");

/// The test plugin in a folder of its own, scanned, with the folder its provider declares.
struct Fixture {
    folder: TempDir,
    database: Database,
    plugin: Plugin,
}

impl Fixture {
    /// The test plugin, after a scan that listed it.
    fn new() -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        let tree = Tree::new(folder.path().join("plugins"));
        let plugin = tree.test_plugin(Format::Clap, "shared");
        plugin.become_library("tutti_shared_plugin");
        let mut fixture = Fixture {
            folder,
            database: Database::new(),
            plugin,
        };
        let scanner = fixture
            .scanner(limits())
            .with_folder(fixture.folder.path().join("plugins"));
        let mut database = Database::new();
        scanner.scan(&mut database).into_iter().for_each(drop);
        fixture.database = database;
        fixture
    }

    fn scanner(&self, limits: Limits) -> Scanner {
        Scanner::new(CHILD, self.folder.path().join("state"))
            .unwrap()
            .with_limits(limits)
    }

    /// The folder the provider declares.
    fn presets(&self) -> PathBuf {
        let mut path = self.plugin.path.clone().into_os_string();
        path.push(".presets");
        path.into()
    }

    /// Writes a file of the declared folder.
    fn file(&self, name: &str, content: &str) -> PathBuf {
        write(&self.presets(), name, content)
    }

    fn ask(&self, scanner: &Scanner) -> Result<Presets, PresetsError> {
        let id: PluginId = "clap:tutti.shared".parse().unwrap();
        scanner
            .presets(&self.database.preferred(&id).expect("the test plugin"))
            .wait()
    }

    fn list(&self, limits: Limits) -> Presets {
        self.ask(&self.scanner(limits)).expect("a list")
    }

    /// The files an attempt leaves in the state folder.
    fn leftovers(&self) -> usize {
        fs::read_dir(self.folder.path().join("state"))
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_type().unwrap().is_file())
            .count()
    }
}

/// Limits a loaded machine meets: the time is for a hang.
fn limits() -> Limits {
    Limits {
        timeout: HANG_GUARD,
        alone_factor: NonZeroU32::MIN,
        kill_timeout: Duration::from_secs(30),
        ..Limits::default()
    }
}

fn names(found: &Presets) -> Vec<&str> {
    found.presets.iter().map(|p| p.name.as_str()).collect()
}

fn built_in() -> Preset {
    Preset {
        name: "Built In".into(),
        location: PresetLocation::Plugin,
        key: Some("built-in".into()),
        plugins: vec!["clap:tutti.shared".parse().unwrap()],
        creators: vec![],
        description: None,
        features: vec![],
        soundpack: None,
        factory: false,
        user: true,
        demo: false,
        favorite: false,
    }
}

#[test]
fn the_folder_the_container_and_the_plugin_are_crawled() {
    let fx = Fixture::new();
    let bank = fx.file(
        "bank.tp-preset",
        "preset Warm|w|clap:tutti.shared,clap:other.synth\n\
         creator Ada\n\
         creator Bo\n\
         description Soft\n\
         feature pad\n\
         feature dark\n\
         soundpack tutti.pack\n\
         preset Cold|c|clap:tutti.shared\n\
         soundpack not.declared\n\
         flags 10\n",
    );
    let deep = fx.file("a/b/Deep.tp-preset", "preset ||clap:tutti.shared\n");
    fx.file("other.tp-preset", "preset Theirs|t|clap:other.synth\n");
    let anyone = fx.file("nobody.tp-preset", "preset Anyone|n|\n");
    let broken = fx.file(
        "broken.tp-preset",
        "preset Half|h|clap:tutti.shared\nfail it is broken\n",
    );
    fx.file("notes.txt", "preset Text|x|clap:tutti.shared\n");

    let found = fx.list(limits());
    let shared: PluginId = "clap:tutti.shared".parse().unwrap();
    let warm = Preset {
        name: "Warm".into(),
        location: PresetLocation::File(bank.clone()),
        key: Some("w".into()),
        plugins: vec![shared.clone(), "clap:other.synth".parse().unwrap()],
        creators: vec!["Ada".into(), "Bo".into()],
        description: Some("Soft".into()),
        features: vec!["pad".into(), "dark".into()],
        soundpack: Some("Test pack".into()),
        // The location's flags, as the header has a preset with none inherit them.
        factory: true,
        user: false,
        demo: false,
        favorite: false,
    };
    // Flags 10 are "user content" and "favorite".
    let cold = Preset {
        name: "Cold".into(),
        key: Some("c".into()),
        plugins: vec![shared.clone()],
        creators: vec![],
        description: None,
        features: vec![],
        soundpack: Some("not.declared".into()),
        factory: false,
        user: true,
        favorite: true,
        ..warm.clone()
    };
    // No name and no key: the file's name.
    let unnamed = Preset {
        name: "Deep".into(),
        location: PresetLocation::File(deep),
        key: None,
        plugins: vec![shared],
        soundpack: None,
        creators: vec![],
        description: None,
        features: vec![],
        ..warm.clone()
    };
    // The file does not say which of its plugins it is for.
    let anyone = Preset {
        name: "Anyone".into(),
        location: PresetLocation::File(anyone),
        key: Some("n".into()),
        plugins: vec![],
        ..unnamed.clone()
    };
    assert_eq!(found.presets, [unnamed, warm, cold, anyone, built_in()]);
    let skipped: Vec<_> = found
        .skipped
        .iter()
        .map(|s| (s.location.clone(), s.reason.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [(Some(PresetLocation::File(broken)), "it is broken")]
    );
    assert_eq!(found.limits_reached, []);
    assert_eq!(fx.leftovers(), 0);
}

#[test]
fn a_folder_that_is_not_there_holds_no_preset() {
    let fx = Fixture::new();
    let found = fx.list(limits());
    assert_eq!(found.presets, [built_in()]);
    assert_eq!(found.skipped, []);
}

#[test]
fn a_provider_that_crashes_fails_the_list_and_not_the_database() {
    let fx = Fixture::new();
    fx.file("a.tp-preset", "crash\n");
    let error = fx.ask(&fx.scanner(limits())).expect_err("a crash");
    assert!(
        matches!(
            error,
            PresetsError::Failed {
                kind: FailureKind::Crashed(Crash::Signal(_) | Crash::Exit(_)),
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(fx.leftovers(), 0);
}

#[test]
fn a_provider_that_never_returns_is_stopped_at_the_time_limit() {
    let fx = Fixture::new();
    fx.file("a.tp-preset", "hang\n");
    // The limit is what is under test, long enough that the child has started by then.
    let timeout = Duration::from_secs(10);
    let error = fx
        .ask(&fx.scanner(Limits {
            timeout,
            ..limits()
        }))
        .expect_err("a hang");
    assert_eq!(
        error,
        PresetsError::Failed {
            kind: FailureKind::TimedOut { limit: timeout },
            message: None
        }
    );
    assert_eq!(fx.leftovers(), 0);
}

#[test]
fn cancel_ends_a_list_that_waits_for_the_plugin() {
    let fx = Fixture::new();
    fx.file("a.tp-preset", "hang\n");
    let cancel = CancelHandle::new();
    let scanner = fx.scanner(limits()).with_cancel(cancel.clone());
    thread::scope(|scope| {
        scope.spawn(|| {
            until("the child", || fx.leftovers() > 0);
            cancel.cancel();
        });
        let error = fx.ask(&scanner).expect_err("cancelled");
        assert!(matches!(error, PresetsError::NotScanned(_)), "{error:?}");
    });
    // The handle stays cancelled: nothing is started.
    let error = fx.ask(&scanner).expect_err("cancelled");
    assert!(matches!(error, PresetsError::NotScanned(_)), "{error:?}");
}

#[test]
fn a_plugin_that_refuses_and_one_with_no_provider_are_told_apart() {
    let fx = Fixture::new();
    let tree = Tree::new(fx.folder.path().join("others"));
    let fault = tree.fault(Format::Clap, "fault", "ok");
    let mut database = Database::new();
    fx.scanner(limits())
        .with_folder(fx.folder.path().join("others"))
        .scan(&mut database)
        .into_iter()
        .for_each(drop);
    let id: PluginId = "clap:tutti.fault".parse().unwrap();
    let plugin = database.preferred(&id).expect("the fault plugin");
    let scanner = fx.scanner(limits());
    assert_eq!(scanner.presets(&plugin).wait(), Ok(Presets::default()));
    fault.mode("refuse");
    let error = scanner.presets(&plugin).wait().expect_err("refused");
    assert!(
        matches!(
            error,
            PresetsError::Failed {
                kind: FailureKind::Refused,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn each_bound_ends_the_list_and_says_so() {
    let fx = Fixture::new();
    for name in ["a", "b", "c"] {
        fx.file(
            &format!("{name}.tp-preset"),
            &format!("preset {name}||clap:tutti.shared\n"),
        );
    }
    fx.file("d/e/f.tp-preset", "preset f||clap:tutti.shared\n");
    assert_eq!(names(&fx.list(limits())), ["a", "b", "c", "f", "Built In"]);

    let depth = fx.list(Limits {
        max_preset_depth: 1,
        ..limits()
    });
    assert_eq!(names(&depth), ["a", "b", "c", "Built In"]);
    assert_eq!(depth.limits_reached, [PresetLimit::Depth]);

    // The provider, the folder and two files.
    let files = fx.list(Limits {
        max_preset_files: 4,
        ..limits()
    });
    assert_eq!(names(&files), ["a", "b"]);
    assert_eq!(files.limits_reached, [PresetLimit::Files]);

    let presets = fx.list(Limits {
        max_presets: 2,
        ..limits()
    });
    assert_eq!(names(&presets), ["a", "b"]);
    assert_eq!(presets.limits_reached, [PresetLimit::Presets]);
}

/// A preset whose text alone is larger than the bound is left out whole, and the ones before it stay.
#[test]
fn the_bytes_of_the_result_are_bounded() {
    let fx = Fixture::new();
    fx.file("a.tp-preset", "preset a||clap:tutti.shared\n");
    let long = "x".repeat(100_000);
    fx.file(
        "b.tp-preset",
        &format!("preset b||clap:tutti.shared\ndescription {long}\n"),
    );
    let found = fx.list(Limits {
        max_preset_bytes: 10_000,
        ..limits()
    });
    assert_eq!(names(&found), ["a"]);
    assert_eq!(found.limits_reached, [PresetLimit::Bytes]);
}

/// A file with more presets than the bound, most of them another plugin's: the provider is stopped all the same.
#[test]
fn presets_of_other_plugins_do_not_use_up_the_bound() {
    let fx = Fixture::new();
    let theirs = "preset t||clap:other.synth\n".repeat(10);
    fx.file(
        "a.tp-preset",
        &format!("{theirs}preset ours||clap:tutti.shared\n"),
    );
    let found = fx.list(Limits {
        max_presets: 2,
        ..limits()
    });
    assert_eq!(names(&found), ["ours", "Built In"]);
    assert_eq!(found.limits_reached, []);
}

#[cfg(unix)]
#[test]
fn a_link_back_into_the_folder_is_not_followed_for_ever() {
    let fx = Fixture::new();
    fx.file("sub/a.tp-preset", "preset a||clap:tutti.shared\n");
    std::os::unix::fs::symlink(fx.presets(), fx.presets().join("sub/back")).unwrap();
    let found = fx.list(limits());
    assert_eq!(names(&found), ["a", "Built In"]);
    assert_eq!(found.skipped, []);
    assert_eq!(found.limits_reached, []);
}

/// On a thread that never blocks, a wait for a list is refused as one, and the list still comes.
#[test]
fn a_thread_that_never_blocks_is_refused_the_wait_and_keeps_the_reply() {
    let fixture = Fixture::new();
    let id: PluginId = "clap:tutti.shared".parse().unwrap();
    let scanner = fixture.scanner(limits());
    let never = hosting::never_block();
    let mut listing = scanner.presets(&fixture.database.preferred(&id).expect("the test plugin"));
    assert!(matches!(
        listing.wait_timeout(HANG_GUARD),
        Err(WaitTimeoutError::Failed(PresetsError::WouldBlock))
    ));
    drop(never);
    listing.wait_timeout(HANG_GUARD).expect("a list");
}
