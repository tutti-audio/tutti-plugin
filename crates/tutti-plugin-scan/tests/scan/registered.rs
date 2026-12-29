//! The Audio Units of the system's list, through a whole scan. The units are Apple's own, which every Mac has.

use tutti_plugin_scan::tutti_plugin_db::{Database, FailureKind, PluginId, PluginRole};
use tutti_plugin_scan::tutti_plugin_types::PresetLocation;
use tutti_plugin_scan::{Limits, PresetLimit, PresetsError, Scanned, Scanner};

const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-scan");

fn delay() -> PluginId {
    "au:aufx/dely/appl".parse().expect("an id")
}

/// The first step alone, so that no plugin file of this computer is opened.
fn search(scanner: &Scanner, database: &mut Database) {
    let step = scanner.scan(database).wait_next();
    assert!(matches!(step, Some(Scanned::Folders { .. })), "{step:?}");
}

#[test]
fn a_scan_of_the_standard_folders_lists_the_audio_units() {
    let state = tempfile::tempdir().expect("a folder");
    let scanner = Scanner::new(CHILD, state.path()).expect("a scanner");
    let mut database = Database::new();
    search(&scanner, &mut database);
    assert!(database.is_empty(), "no standard folder was asked for");

    let scanner = scanner.with_standard_folders();
    search(&scanner, &mut database);
    let found = database.preferred(&delay()).expect("Apple's delay");
    assert_eq!(found.record, None);
    assert_eq!(found.plugin.vendor.as_deref(), Some("Apple"));
    assert_eq!(found.plugin.name, "AUDelay");
    assert!(found.plugin.version.is_some());
    assert_eq!(found.plugin.role(), PluginRole::Effect);
    for found in database.plugins() {
        let PluginId::Au(id) = &found.plugin.id else {
            panic!("no file was opened: {found:?}");
        };
        let kinds = [
            b"aufx", b"aumf", b"aumu", b"augn", b"aumi", b"aumx", b"aupn", b"aufc", b"auol",
        ];
        assert!(kinds.contains(&&id.kind), "{id} is no plugin");
    }
}

#[test]
fn a_scan_forgets_a_unit_the_system_no_longer_lists() {
    let state = tempfile::tempdir().expect("a folder");
    let scanner = Scanner::new(CHILD, state.path())
        .expect("a scanner")
        .with_standard_folders();
    let mut database = Database::new();
    search(&scanner, &mut database);
    let mut gone = database
        .preferred(&delay())
        .expect("Apple's delay")
        .plugin
        .clone();
    gone.id = "au:aufx/none/none".parse().expect("an id");
    let gone_id = gone.id.clone();
    database.set_registered([gone]);
    search(&scanner, &mut database);
    assert!(database.preferred(&gone_id).is_none());
    assert!(database.preferred(&delay()).is_some());
}

#[test]
fn a_scan_that_does_not_read_the_list_leaves_the_units() {
    let state = tempfile::tempdir().expect("a folder");
    let scanner = Scanner::new(CHILD, state.path()).expect("a scanner");
    let mut database = Database::new();
    search(&scanner.clone().with_standard_folders(), &mut database);
    let before = database.clone();
    search(&scanner, &mut database);
    assert_eq!(database, before);
    assert!(database.preferred(&delay()).is_some());
}

/// Apple's distortion, which comes with presets.
fn distortion() -> PluginId {
    "au:aufx/dist/appl".parse().expect("an id")
}

#[test]
fn the_presets_of_an_audio_unit_are_the_ones_it_comes_with() {
    let state = tempfile::tempdir().expect("a folder");
    let scanner = Scanner::new(CHILD, state.path())
        .expect("a scanner")
        .with_standard_folders();
    let mut database = Database::new();
    search(&scanner, &mut database);
    let unit = database.preferred(&distortion()).expect("Apple's unit");

    let found = scanner.presets(&unit).wait().expect("the list");
    assert!(found.limits_reached.is_empty() && found.skipped.is_empty());
    assert!(found.presets.len() > 1);
    assert!(found.presets.iter().all(|preset| !preset.name.is_empty()));
    let first = &found.presets[0];
    assert_eq!(first.location, PresetLocation::Plugin);
    assert_eq!(first.key.as_deref(), Some("0"));
    assert_eq!(first.plugins, [distortion()]);
    assert!(first.factory && !first.user);

    let scanner = scanner.with_limits(Limits {
        max_presets: 1,
        ..Limits::default()
    });
    let bounded = scanner.presets(&unit).wait().expect("the list");
    assert_eq!(bounded.presets, found.presets[..1]);
    assert_eq!(bounded.limits_reached, [PresetLimit::Presets]);
}

#[test]
fn a_unit_that_is_gone_has_no_list_of_presets() {
    let state = tempfile::tempdir().expect("a folder");
    let scanner = Scanner::new(CHILD, state.path())
        .expect("a scanner")
        .with_standard_folders();
    let mut database = Database::new();
    search(&scanner, &mut database);
    let mut unit = database
        .preferred(&delay())
        .expect("Apple's delay")
        .plugin
        .clone();
    unit.id = "au:aufx/none/none".parse().expect("an id");
    let id = unit.id.clone();
    database.set_registered([unit]);
    let gone = database.preferred(&id).expect("registered");
    let answer = scanner.presets(&gone).wait();
    assert!(
        matches!(
            answer,
            Err(PresetsError::Failed {
                kind: FailureKind::Io(_),
                ..
            })
        ),
        "{answer:?}"
    );
}
