use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};
use tutti_plugin_db::{
    AttemptId, ClassUid, Contents, Crash, Database, Failure, FailureKind, Fingerprint, Format,
    Interruption, IoKind, MalformedKind, Note, PluginId, Status, Timestamp,
};

use crate::support::{
    attempt, clap_id, contents, failed, file, fingerprint, listed, observation, plugin, record,
    vst3_id,
};

/// A database with every kind of record: listed (with each note), failed, suspected, with observations.
fn full() -> Database {
    let mut with_notes = contents(vec![plugin(clap_id("com.x.a")), plugin(clap_id("com.x.b"))]);
    with_notes.factory_flags = 0b101;
    with_notes.plugins[0].vendor = Some("Vendor".to_owned());
    with_notes.plugins[0].tags = vec!["instrument".to_owned(), "stereo".to_owned()];
    with_notes.plugins[0].replaces = vec![clap_id("com.example.old")];
    with_notes.notes = vec![
        Note::Suspect(vec![observation(
            2,
            FailureKind::Interrupted(Interruption::Signal(9)),
        )]),
        Note::UnloadHung {
            attempt: attempt(3),
        },
        Note::UnloadCrashed {
            attempt: attempt(4),
        },
        Note::Skipped {
            index: 2,
            kind: FailureKind::Malformed(MalformedKind::Descriptor),
            message: "a name that is not text".to_owned(),
        },
        Note::ReplacesUnread {
            kind: FailureKind::Malformed(MalformedKind::Descriptor),
            message: "not a moduleinfo.json".to_owned(),
        },
    ];
    let mut with_companion = file("d/a.clap", Format::Clap, 1, 2);
    with_companion.fingerprint = Fingerprint {
        companions: [("Info.plist".to_owned(), fingerprint().module)].into(),
        ..fingerprint()
    };
    let streak = vec![
        observation(5, FailureKind::Crashed(Crash::Signal(11))),
        observation(
            6,
            FailureKind::TimedOut {
                limit: Duration::from_millis(1500),
            },
        ),
    ];
    let suspected = Failure {
        kind: FailureKind::TimedOut {
            limit: Duration::from_millis(1500),
        },
        first: Timestamp { secs: -5, nanos: 7 },
        last: Timestamp {
            secs: 9,
            nanos: 999_999_999,
        },
        attempts: 2,
        observations: streak,
        message: Some("did not finish".to_owned()),
    };
    let mut alone = observation(7, FailureKind::Malformed(MalformedKind::DuplicateId));
    alone.alone = true;
    let mut kinds = Vec::new();
    for kind in [
        FailureKind::Refused,
        FailureKind::SystemRefused,
        FailureKind::Incompatible,
        FailureKind::Io(IoKind::PermissionDenied),
        FailureKind::Crashed(Crash::Panic),
        FailureKind::Crashed(Crash::Exit(-1)),
        FailureKind::Interrupted(Interruption::Unknown),
    ] {
        kinds.push(failed(
            file(&format!("k/{}.vst3", kinds.len()), Format::Vst3, 2, 1),
            kind,
        ));
    }
    let mut records = vec![
        record(with_companion, Status::Listed(with_notes)),
        listed(file("d/b.vst3", Format::Vst3, 1, 1), &[vst3_id(0xAB)]),
        record(
            file("d/c.vst3", Format::Vst3, 1, 1),
            Status::Suspected(suspected),
        ),
        record(
            file("d/d.vst3", Format::Vst3, 3, 1),
            Status::Failed(Failure {
                kind: FailureKind::Malformed(MalformedKind::DuplicateId),
                first: Timestamp { secs: 1, nanos: 0 },
                last: Timestamp { secs: 1, nanos: 0 },
                attempts: 1,
                observations: vec![alone],
                message: None,
            }),
        ),
        record(
            file("d/e.vst3", Format::Vst3, 1, 1),
            Status::Listed(Contents {
                notes: Vec::new(),
                ..contents(vec![plugin(vst3_id(7))])
            }),
        ),
    ];
    records.extend(kinds);
    let mut database = Database::try_from(records).unwrap();
    let mut unit = plugin("au:aufx/dely/appl".parse().unwrap());
    unit.version = Some("1.7.0".to_owned());
    database.set_registered([unit]);
    database
}

#[test]
fn a_database_round_trips_through_json_with_every_record() {
    let db = full();
    let json = serde_json::to_string(&db).unwrap();
    let back: Database = serde_json::from_str(&json).unwrap();
    assert_eq!(back, db);
    // The index is rebuilt: resolution works on the restored database.
    assert_eq!(
        back.preferred(&vst3_id(0xAB))
            .map(|l| &l.record.unwrap().file.path),
        db.preferred(&vst3_id(0xAB))
            .map(|l| &l.record.unwrap().file.path)
    );
    assert_eq!(
        back.preferred(&clap_id("com.x.b")).unwrap().plugin.id,
        clap_id("com.x.b")
    );
}

#[test]
fn the_document_has_the_files_in_path_order_and_the_registered_plugins() {
    let value = serde_json::to_value(full()).unwrap();
    let records = value["files"].as_array().unwrap();
    assert_eq!(records.len(), full().records().len());
    let paths: Vec<&str> = records
        .iter()
        .map(|record| record["file"]["path"].as_str().unwrap())
        .collect();
    assert!(paths.windows(2).all(|pair| pair[0] < pair[1]), "{paths:?}");
    let registered = value["registered"].as_array().unwrap();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0]["id"], json!("au:aufx/dely/appl"));
}

#[test]
fn ids_are_their_text_in_the_document() {
    let uid = ClassUid::from([
        0xE8, 0x31, 0xFF, 0x31, 0xF2, 0xD5, 0x43, 0x01, 0x92, 0x8E, 0xBB, 0xEE, 0x25, 0x69, 0x78,
        0x02,
    ]);
    assert_eq!(
        serde_json::to_value(uid).unwrap(),
        json!("E831FF31F2D54301928EBBEE25697802")
    );
    assert_eq!(
        serde_json::to_value(PluginId::Vst3(uid)).unwrap(),
        json!("vst3:E831FF31F2D54301928EBBEE25697802")
    );
    assert_eq!(
        serde_json::to_value(clap_id("com.x.a")).unwrap(),
        json!("clap:com.x.a")
    );
    assert_eq!(
        serde_json::to_value(AttemptId::from([0xAB; 16])).unwrap(),
        json!("ab".repeat(16))
    );
    // Either case reads.
    assert_eq!(
        serde_json::from_value::<AttemptId>(json!("AB".repeat(16))).unwrap(),
        AttemptId::from([0xAB; 16])
    );
    assert_eq!(
        serde_json::from_value::<ClassUid>(json!("e831ff31f2d54301928ebbee25697802")).unwrap(),
        uid
    );
}

#[test]
fn a_bad_id_in_the_document_is_an_error() {
    for bad in [
        "vst3:E831",
        "clap:",
        "clap:   ",
        "au:x",
        "aax:x",
        "vst3:ZZ31FF31F2D54301928EBBEE25697802",
    ] {
        assert!(
            serde_json::from_value::<PluginId>(json!(bad)).is_err(),
            "{bad:?}"
        );
    }
    assert!(serde_json::from_value::<AttemptId>(json!("abc")).is_err());
    assert!(serde_json::from_value::<ClassUid>(json!(12)).is_err());
}

/// The document of `full()` with one change, read back.
fn read_with(edit: impl FnOnce(&mut Vec<Value>)) -> Result<Database, serde_json::Error> {
    let mut document = serde_json::to_value(full()).unwrap();
    edit(document["files"].as_array_mut().unwrap());
    serde_json::from_value(document)
}

/// The record of `d/b.vst3` in a document.
fn b(records: &mut [Value]) -> &mut Value {
    records
        .iter_mut()
        .find(|record| {
            record["file"]["path"]
                .as_str()
                .is_some_and(|p| p.ends_with("b.vst3"))
        })
        .unwrap()
}

#[test]
fn a_document_with_an_invalid_record_is_an_error_never_a_database_that_breaks_an_invariant() {
    assert!(read_with(|_| {}).is_ok());
    // A path that is not absolute.
    let relative = read_with(|records| b(records)["file"]["path"] = json!("plugins/b.vst3"));
    assert!(relative.unwrap_err().to_string().contains("not absolute"));
    // A duplicate id inside a listing.
    let duplicate = read_with(|records| {
        let plugins = b(records)["status"]["Listed"]["plugins"]
            .as_array_mut()
            .unwrap();
        plugins.push(plugins[0].clone());
    });
    assert!(duplicate.unwrap_err().to_string().contains("twice"));
    // An id of another format than the file.
    let mismatch =
        read_with(|records| b(records)["status"]["Listed"]["plugins"][0]["id"] = json!("clap:x"));
    assert!(mismatch.unwrap_err().to_string().contains("another format"));
    // An empty listing.
    let empty = read_with(|records| b(records)["status"]["Listed"]["plugins"] = json!([]));
    assert!(empty.unwrap_err().to_string().contains("no plugin"));
    // An out-of-range value: an id that is not 32 hex digits.
    let range =
        read_with(|records| b(records)["status"]["Listed"]["plugins"][0]["id"] = json!("vst3:00"));
    assert!(range.is_err());
    // A record's attempt that is not an id.
    assert!(read_with(|records| b(records)["attempt"] = json!("nope")).is_err());
}

#[test]
fn an_optional_field_missing_from_the_document_reads_as_none() {
    let db = read_with(|records| {
        let plugin = b(records)["status"]["Listed"]["plugins"][0]
            .as_object_mut()
            .unwrap();
        for key in ["vendor", "version", "url", "description"] {
            assert!(plugin.remove(key).is_some());
        }
    })
    .unwrap();
    let located = db.preferred(&vst3_id(0xAB)).unwrap();
    assert_eq!(
        (&located.plugin.vendor, &located.plugin.url),
        (&None, &None)
    );
}

#[test]
fn a_timestamp_round_trips_for_every_range() {
    for time in [
        UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700),
        UNIX_EPOCH,
        UNIX_EPOCH - Duration::new(1, 100),
        UNIX_EPOCH - Duration::new(86_400 * 365 * 100, 0),
    ] {
        let t = Timestamp::from(time);
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(
            serde_json::from_str::<Timestamp>(&json).unwrap(),
            t,
            "{json}"
        );
    }
}

#[test]
fn a_timestamp_with_nanos_out_of_range_is_an_error() {
    let ok: Timestamp = serde_json::from_value(json!({ "secs": 1, "nanos": 999_999_999 })).unwrap();
    assert_eq!(
        ok,
        Timestamp {
            secs: 1,
            nanos: 999_999_999
        }
    );
    for nanos in [1_000_000_000_u64, 4_000_000_000] {
        let err =
            serde_json::from_value::<Timestamp>(json!({ "secs": 1, "nanos": nanos })).unwrap_err();
        assert!(err.to_string().contains("nanos"), "{err}");
    }
    // Inside a record too: a restored `started` cannot misorder.
    let bad = read_with(|records| b(records)["started"]["nanos"] = json!(1_000_000_000_u64));
    assert!(bad.is_err());
}

#[test]
fn a_format_is_its_lowercase_text_in_the_document() {
    assert_eq!(serde_json::to_value(Format::Vst3).unwrap(), json!("vst3"));
    assert_eq!(
        serde_json::from_value::<Format>(json!("clap")).unwrap(),
        Format::Clap
    );
    assert!(serde_json::from_value::<Format>(json!("Clap")).is_err());
}

#[test]
fn a_document_with_one_path_twice_is_an_error() {
    let dup = read_with(|records| records.push(records[0].clone()));
    assert!(dup.unwrap_err().to_string().contains("same path"));
}

/// Files of an earlier version have no `replaces`.
#[test]
fn a_plugin_saved_without_what_it_replaces_replaces_nothing() {
    let saved = plugin(clap_id("com.x.a"));
    let mut json = serde_json::to_value(&saved).unwrap();
    json.as_object_mut().unwrap().remove("replaces").unwrap();

    let read: tutti_plugin_db::PluginRecord = serde_json::from_value(json).unwrap();

    assert_eq!(read, saved);
}
