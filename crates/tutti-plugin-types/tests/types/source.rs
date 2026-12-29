//! What to load, from a plugin a scan found.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tutti_plugin_db::{
    AttemptId, Contents, Database, FileRecord, FileStamp, Fingerprint, Format, PluginFile,
    PluginId, PluginRecord, SearchFolder, Status, Timestamp,
};
use tutti_plugin_types::PluginSource;

fn plugin(id: &str) -> PluginRecord {
    PluginRecord {
        id: id.parse().expect("an id"),
        name: String::new(),
        vendor: None,
        version: None,
        url: None,
        description: None,
        tags: Vec::new(),
        replaces: Vec::new(),
    }
}

fn source_of(database: &Database, id: &str) -> PluginSource {
    let id: PluginId = id.parse().expect("an id");
    database.preferred(&id).expect("found").into()
}

#[test]
fn a_registered_plugin_is_loaded_by_its_id_alone() {
    let mut database = Database::new();
    database.set_registered([plugin("au:aufx/dely/appl")]);
    let source = source_of(&database, "au:aufx/dely/appl");
    assert_eq!(source.path(), None);
    assert_eq!(source.id(), Some(&plugin("au:aufx/dely/appl").id));
}

#[test]
fn a_plugin_in_a_file_is_loaded_from_the_path_the_search_found() {
    let folder = PathBuf::from(if cfg!(windows) { "C:\\clap" } else { "/clap" });
    let stamp = FileStamp {
        size: 1,
        modified: None,
        changed: None,
        identity: None,
    };
    let file = PluginFile {
        path: folder.join("real.clap"),
        load_path: folder.join("link.clap"),
        format: Format::Clap,
        folder: SearchFolder {
            path: folder.clone(),
            group: 1,
            index: 1,
        },
        fingerprint: Fingerprint {
            scheme: 1,
            module: stamp,
            companions: BTreeMap::new(),
        },
    };
    let mut database = Database::new();
    database
        .insert(FileRecord {
            file,
            started: Timestamp { secs: 0, nanos: 0 },
            attempt: AttemptId::from([0; 16]),
            scanner_version: 1,
            status: Status::Listed(Contents {
                plugins: vec![plugin("clap:synth")],
                factory_flags: 0,
                notes: Vec::new(),
            }),
        })
        .expect("a valid record");
    let source = source_of(&database, "clap:synth");
    assert_eq!(source.path(), Some(folder.join("link.clap").as_path()));
    assert_eq!(source.id(), Some(&plugin("clap:synth").id));
}

#[test]
fn a_source_of_an_audio_unit_has_no_path() {
    let id: PluginId = "au:aufx/dely/appl".parse().expect("an id");
    let source = PluginSource::new("Delay.component").with_id(id.clone());
    assert_eq!(source, PluginSource::from(id));
    assert_eq!(source.path(), None);
}
