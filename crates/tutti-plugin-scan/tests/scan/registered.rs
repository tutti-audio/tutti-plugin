//! The Audio Units of the system's list, through a whole scan. The units are Apple's own, which every Mac has.

use tutti_plugin_scan::tutti_plugin_db::{Database, PluginId, PluginRole};
use tutti_plugin_scan::{PresetsError, Scanned, Scanner};

const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-scan");

fn delay() -> PluginId {
    "au:aufx/dely/appl".parse().expect("an id")
}

/// The first step alone, so that no plugin file of this computer is opened.
fn search(scanner: &Scanner, database: &mut Database) {
    let step = scanner.scan(database).next();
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

    let presets = scanner.presets(&found);
    assert!(
        matches!(presets, Err(PresetsError::Failed { .. })),
        "{presets:?}"
    );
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
