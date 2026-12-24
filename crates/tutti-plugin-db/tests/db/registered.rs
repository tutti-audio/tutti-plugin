//! The plugins the system lists itself, beside those in files.

use tutti_plugin_db::{AuId, Database, Format, PluginId, PluginRecord};

use crate::support::{clap_id, file, listed, plugin};

fn unit(subtype: &[u8; 4], name: &str) -> PluginRecord {
    let id = AuId {
        kind: *b"aufx",
        subtype: *subtype,
        manufacturer: *b"appl",
    };
    PluginRecord {
        name: name.to_owned(),
        ..plugin(PluginId::Au(id))
    }
}

fn names(database: &Database) -> Vec<&str> {
    database
        .plugins()
        .map(|found| &*found.plugin.name)
        .collect()
}

#[test]
fn a_registered_plugin_is_found_by_its_id_and_has_no_record() {
    let mut database = Database::new();
    let delay = unit(b"dely", "Delay");
    database.set_registered([delay.clone()]);
    let found = database.preferred(&delay.id).expect("registered");
    assert_eq!((found.plugin, found.record), (&delay, None));
    assert_eq!(database.copies(&delay.id).count(), 1);
    assert!(!database.is_empty());
    assert_eq!(database.records().len(), 0);
}

#[test]
fn registered_plugins_come_after_those_in_files() {
    let mut database = Database::new();
    database.set_registered([unit(b"filt", "Filter"), unit(b"dely", "Delay")]);
    let synth = clap_id("synth");
    let record = listed(
        file("d/a.clap", Format::Clap, 1, 1),
        std::slice::from_ref(&synth),
    );
    let path = record.file.path.clone();
    database.insert(record).expect("a valid record");
    assert_eq!(names(&database), ["plugin clap:synth", "Delay", "Filter"]);
    database.remove(path);
    assert_eq!(names(&database), ["Delay", "Filter"]);
}

#[test]
fn a_new_list_replaces_the_one_before() {
    let mut database = Database::new();
    database.set_registered([unit(b"dely", "Delay"), unit(b"filt", "Filter")]);
    database.set_registered([unit(b"filt", "New filter"), unit(b"filt", "Its double")]);
    assert_eq!(names(&database), ["New filter"]);
    assert!(database.preferred(&unit(b"dely", "").id).is_none());
    database.set_registered([]);
    assert!(database.is_empty());
}
