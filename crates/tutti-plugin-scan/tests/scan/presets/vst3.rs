//! A VST 3 plugin's presets: the `.vstpreset` files of its class below `<company>/<plugin name>`. No plugin is
//! loaded, so the database's record is made by hand.

use std::path::Path;

use tempfile::TempDir;
use tutti_plugin_scan::tutti_plugin_db::{
    AttemptId, Contents, Database, FileRecord, FileStamp, Fingerprint, Format, PluginFile,
    PluginId, PluginRecord, SearchFolder, Status, Timestamp,
};
use tutti_plugin_scan::tutti_plugin_types::PresetLocation;
use tutti_plugin_scan::{CancelHandle, Limits, PresetLimit, Presets, PresetsError, Scanner};

use super::write;

const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-scan");
const CLASS: &str = "000102030405060708090A0B0C0D0E0F";
const OTHER: &str = "F0E0D0C0B0A090807060504030201000";

fn id() -> PluginId {
    format!("vst3:{CLASS}").parse().unwrap()
}

/// A database that holds one plugin, "Delay: A/B" of "Acme".
fn database(folder: &Path) -> Database {
    let path = folder.join("Delay.vst3");
    let stamp = FileStamp {
        size: 1,
        modified: None,
        changed: None,
        identity: None,
    };
    let time = Timestamp { secs: 0, nanos: 0 };
    let record = FileRecord {
        file: PluginFile {
            load_path: path.clone(),
            format: Format::Vst3,
            folder: SearchFolder {
                path: folder.to_path_buf(),
                group: 0,
                index: 0,
            },
            fingerprint: Fingerprint {
                scheme: 1,
                module: stamp,
                companions: Default::default(),
            },
            path,
        },
        started: time,
        attempt: AttemptId::from([1; 16]),
        scanner_version: 1,
        status: Status::Listed(Contents {
            plugins: vec![PluginRecord {
                id: id(),
                name: "Delay: A/B".into(),
                vendor: Some("Acme".into()),
                version: None,
                url: None,
                description: None,
                tags: vec![],
                replaces: Vec::new(),
            }],
            factory_flags: 0,
            notes: vec![],
        }),
    };
    let mut database = Database::new();
    database.insert(record).unwrap();
    database
}

/// A preset file's header (`vstpresetfile.h`): `VST3`, version 1, the class id's characters, the list's offset.
fn preset(class: &str) -> Vec<u8> {
    let mut file = b"VST3\x01\0\0\0".to_vec();
    file.extend_from_slice(class.as_bytes());
    file.extend_from_slice(&48_i64.to_le_bytes());
    file
}

fn list(folder: &TempDir, scanner: Scanner) -> Result<Presets, PresetsError> {
    let database = database(folder.path());
    scanner.presets(&database.preferred(&id()).unwrap()).recv()
}

fn scanner(folder: &TempDir) -> Scanner {
    Scanner::new(CHILD, folder.path().join("state"))
        .unwrap()
        .with_preset_folder(folder.path().join("presets"))
}

#[test]
fn the_files_of_the_class_are_listed_by_their_names() {
    let folder = tempfile::tempdir().unwrap();
    // `:` and `/` are `_` in the folder's name (the portal's "Preset Locations").
    let ours = folder.path().join("presets/Acme/Delay_ A_B");
    let pad = write(&ours, "Warm Pad.vstpreset", preset(CLASS));
    let deep = write(&ours, "Bass/Low.vstpreset", preset(CLASS));
    write(&ours, "Theirs.vstpreset", preset(OTHER));
    let cut = write(&ours, "Cut.vstpreset", &preset(CLASS)[..47]);
    let text = write(
        &ours,
        "Text.vstpreset",
        "not a preset, but as long as a header is",
    );
    write(&ours, "Readme.txt", preset(CLASS));
    // Another plugin's folder.
    write(
        &folder.path().join("presets/Acme/Reverb"),
        "Hall.vstpreset",
        preset(CLASS),
    );

    let found = list(&folder, scanner(&folder)).unwrap();
    let listed: Vec<_> = found
        .presets
        .iter()
        .map(|p| (p.name.as_str(), p.location.clone()))
        .collect();
    assert_eq!(
        listed,
        [
            ("Low", PresetLocation::File(deep)),
            ("Warm Pad", PresetLocation::File(pad)),
        ]
    );
    for preset in &found.presets {
        assert_eq!(preset.plugins, [id()]);
        assert_eq!(preset.key, None);
        // A folder the app added says nothing of who made its presets.
        assert!(!preset.factory && !preset.user);
    }
    let skipped: Vec<_> = found.skipped.iter().map(|s| s.location.clone()).collect();
    assert_eq!(
        skipped,
        [cut, text].map(|path| Some(PresetLocation::File(path)))
    );
    assert_eq!(found.limits_reached, []);
}

#[test]
fn the_bounds_hold_without_a_child_and_cancel_stops_it() {
    let folder = tempfile::tempdir().unwrap();
    let ours = folder.path().join("presets/Acme/Delay_ A_B");
    for name in ["a", "b", "c"] {
        write(&ours, &format!("{name}.vstpreset"), preset(CLASS));
    }
    let bounded = scanner(&folder).with_limits(Limits {
        max_presets: 2,
        ..Limits::default()
    });
    let found = list(&folder, bounded).unwrap();
    assert_eq!(found.presets.len(), 2);
    assert_eq!(found.limits_reached, [PresetLimit::Presets]);

    let cancel = CancelHandle::new();
    cancel.cancel();
    let error = list(&folder, scanner(&folder).with_cancel(cancel)).expect_err("cancelled");
    assert!(matches!(error, PresetsError::NotScanned(_)), "{error:?}");
}

/// The search of the folders runs no child that could be killed: it looks at the time between files.
#[test]
fn the_search_ends_at_the_time_limit() {
    let folder = tempfile::tempdir().unwrap();
    let ours = folder.path().join("presets/Acme/Delay_ A_B");
    write(&ours, "Warm Pad.vstpreset", preset(CLASS));
    let limits = Limits {
        timeout: std::time::Duration::ZERO,
        ..Limits::default()
    };
    let presets = list(&folder, scanner(&folder).with_limits(limits)).unwrap();
    assert_eq!(presets.presets, []);
    assert_eq!(presets.limits_reached, [PresetLimit::SearchTime]);
}
