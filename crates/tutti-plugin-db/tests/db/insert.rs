use std::path::PathBuf;

use tutti_plugin_db::{
    Database, FailureKind, Format, InvalidKind, InvalidRecord, PluginId, Status,
};

use crate::support::{
    abs, clap_id, contents, failed, file, listed, plugin, record, timed_out, vst3_id,
};

fn put(db: &mut Database, record: tutti_plugin_db::FileRecord) {
    db.insert(record).unwrap();
}

fn refused(db: &mut Database, record: tutti_plugin_db::FileRecord) -> InvalidRecord {
    let before = db.clone();
    let err = db.insert(record).unwrap_err();
    assert_eq!(*db, before, "a refused record changed the database");
    err
}

#[test]
fn a_relative_path_is_refused_for_every_status() {
    let mut relative = file("x", Format::Vst3, 1, 1);
    relative.path = PathBuf::from("plugins/x.vst3");
    for record in [
        listed(relative.clone(), &[vst3_id(1)]),
        failed(relative, FailureKind::Refused),
    ] {
        let err = refused(&mut Database::new(), record);
        assert_eq!(err.kind(), InvalidKind::RelativePath);
        assert_eq!(err.path(), PathBuf::from("plugins/x.vst3").as_path());
    }
}

#[test]
fn an_id_of_another_format_than_the_file_is_refused() {
    let err = refused(
        &mut Database::new(),
        listed(
            file("a.clap", Format::Clap, 1, 1),
            &[clap_id("a"), vst3_id(1)],
        ),
    );
    assert_eq!(err.kind(), InvalidKind::FormatMismatch);
    assert_eq!(err.path(), abs("a.clap").as_path());
}

#[test]
fn an_id_twice_in_one_listing_is_refused() {
    let err = refused(
        &mut Database::new(),
        listed(
            file("a.clap", Format::Clap, 1, 1),
            &[clap_id("a"), clap_id("b"), clap_id("a")],
        ),
    );
    assert_eq!(err.kind(), InvalidKind::DuplicateId);
}

#[test]
fn a_listing_without_a_plugin_is_refused() {
    let err = refused(
        &mut Database::new(),
        listed(file("a.clap", Format::Clap, 1, 1), &[]),
    );
    assert_eq!(err.kind(), InvalidKind::EmptyListing);
}

#[test]
fn an_empty_or_blank_name_is_legal_and_stored_as_given() {
    let mut db = Database::new();
    let mut empty = plugin(vst3_id(1));
    empty.name = String::new();
    let mut blank = plugin(vst3_id(2));
    blank.name = "  ".to_owned();
    let path = file("a.vst3", Format::Vst3, 1, 1);
    put(
        &mut db,
        record(path.clone(), Status::Listed(contents(vec![empty, blank]))),
    );
    let names: Vec<&str> = db
        .plugins()
        .map(|located| located.plugin.name.as_str())
        .collect();
    assert_eq!(names, ["", "  "]);
}

#[test]
fn insert_and_remove_return_the_record_they_replaced_or_removed() {
    let mut db = Database::new();
    let first = listed(file("a.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]);
    let second = listed(file("a.vst3", Format::Vst3, 1, 1), &[vst3_id(2)]);
    assert_eq!(db.insert(first.clone()), Ok(None));
    assert_eq!(db.insert(second.clone()), Ok(Some(first)));
    assert_eq!(db.remove(abs("a.vst3")), Some(second));
    assert!(db.is_empty());
}

#[test]
fn removing_an_unknown_path_is_none() {
    let mut db = Database::new();
    assert_eq!(db.remove(abs("nothing.vst3")), None);
    assert_eq!(db.remove(PathBuf::from("relative")), None);
}

#[test]
fn put_replaces_the_record_whole_without_merging() {
    let mut db = Database::new();
    put(
        &mut db,
        listed(
            file("a.vst3", Format::Vst3, 1, 1),
            &[vst3_id(1), vst3_id(2)],
        ),
    );
    put(
        &mut db,
        listed(
            file("a.vst3", Format::Vst3, 1, 1),
            &[vst3_id(2), vst3_id(3)],
        ),
    );
    let ids: Vec<PluginId> = db
        .plugins()
        .map(|located| located.plugin.id.clone())
        .collect();
    assert_eq!(ids, [vst3_id(2), vst3_id(3)]);
    assert!(db.preferred(&vst3_id(1)).is_none());
    // A failure replaces a listing: the old listing described bytes that are gone.
    put(
        &mut db,
        failed(file("a.vst3", Format::Vst3, 1, 1), timed_out()),
    );
    assert_eq!(db.records().len(), 1);
    assert_eq!(db.plugins().count(), 0);
    assert!(db.preferred(&vst3_id(2)).is_none());
}

#[test]
fn files_are_in_path_order_and_every_view_agrees() {
    let mut db = Database::new();
    for name in ["c.vst3", "a.vst3", "b.vst3"] {
        put(
            &mut db,
            listed(
                file(name, Format::Vst3, 1, 1),
                &[vst3_id(name.as_bytes()[0])],
            ),
        );
    }
    let paths: Vec<PathBuf> = db
        .records()
        .map(|record| record.file.path.clone())
        .collect();
    assert_eq!(paths, [abs("a.vst3"), abs("b.vst3"), abs("c.vst3")]);
    assert_eq!(db.records().len(), 3);
    assert_eq!(db.records().len(), 3);
    assert!(
        db.records()
            .next_back()
            .is_some_and(|record| record.file.path == abs("c.vst3"))
    );
    assert!((&db).into_iter().eq(db.records()));
    assert_eq!(
        db.get(abs("b.vst3")).map(|record| &record.file.path),
        Some(&abs("b.vst3"))
    );
    assert!(db.get(abs("d.vst3")).is_none());
}

/// The oracle: every plugin of every Listed record with this id, found by walking the records, in resolution order.
fn linear_copies(db: &Database, id: &PluginId) -> Vec<PathBuf> {
    let mut found: Vec<(u8, u16, PathBuf)> = db
        .plugins()
        .filter(|located| &located.plugin.id == id)
        .map(|located| {
            (
                located.record.unwrap().file.folder.group,
                located.record.unwrap().file.folder.index,
                located.record.unwrap().file.path.clone(),
            )
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, _, path)| path).collect()
}

#[test]
fn the_index_agrees_with_a_linear_scan_through_puts_replacements_and_removals() {
    let ids: Vec<PluginId> = (1..=4).map(vst3_id).collect();
    let mut db = Database::new();
    // A fixed script, by hand: the same id in several files at several ranks, then replacements and removals.
    let script: [(&str, u8, u16, &[usize]); 6] = [
        ("p/a.vst3", 2, 3, &[0, 1]),
        ("p/b.vst3", 2, 2, &[1, 2]),
        ("p/c.vst3", 0, 0, &[1]),
        ("q/d.vst3", 3, 1, &[0, 1, 2, 3]),
        ("p/b.vst3", 1, 1, &[2]),
        ("q/e.vst3", 2, 2, &[3, 0]),
    ];
    for (name, group, index, expected) in script {
        let expected: Vec<PluginId> = expected.iter().map(|&i| ids[i].clone()).collect();
        put(
            &mut db,
            listed(file(name, Format::Vst3, group, index), &expected),
        );
    }
    put(
        &mut db,
        failed(file("p/a.vst3", Format::Vst3, 2, 3), FailureKind::Refused),
    );
    db.remove(abs("q/d.vst3"));
    db.remove(abs("not/there.vst3"));
    for id in &ids {
        let copies: Vec<PathBuf> = db
            .copies(id)
            .map(|located| located.record.unwrap().file.path.clone())
            .collect();
        assert_eq!(copies, linear_copies(&db, id), "{id}");
        assert_eq!(db.copies(id).count(), copies.len(), "{id}");
        assert_eq!(
            db.preferred(id)
                .map(|located| located.record.unwrap().file.path.clone()),
            copies.first().cloned(),
            "{id}"
        );
        assert!(db.copies(id).all(|located| &located.plugin.id == id));
    }
    // The script leaves id 1 (index 1) in c (0,0) and nothing else of rank before it.
    assert_eq!(
        db.preferred(&ids[1])
            .map(|located| located.record.unwrap().file.path.clone()),
        Some(abs("p/c.vst3"))
    );
}

#[test]
fn a_database_is_built_from_records_checked_as_insert_checks_them() {
    let ok = listed(file("a.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]);
    let db = Database::try_from(vec![
        ok.clone(),
        failed(file("b.vst3", Format::Vst3, 1, 1), FailureKind::Refused),
    ])
    .unwrap();
    assert_eq!(db.records().len(), 2);
    assert!(db.preferred(&vst3_id(1)).is_some());

    let bad = listed(
        file("c.vst3", Format::Vst3, 1, 1),
        &[vst3_id(1), vst3_id(1)],
    );
    let err = Database::try_from(vec![ok, bad]).unwrap_err();
    assert_eq!(err.kind(), InvalidKind::DuplicateId);
}

#[test]
fn a_path_twice_in_a_collection_is_refused() {
    let first = listed(file("a.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]);
    let second = failed(file("a.vst3", Format::Vst3, 1, 1), FailureKind::Refused);
    let err = Database::try_from(vec![first, second]).unwrap_err();
    assert_eq!(err.kind(), InvalidKind::DuplicatePath);
    assert_eq!(err.path(), abs("a.vst3").as_path());
}

#[test]
fn a_refused_record_comes_back_whole() {
    let mut relative = file("x", Format::Vst3, 1, 1);
    relative.path = PathBuf::from("plugins/x.vst3");
    let bad = listed(relative, &[vst3_id(1)]);
    let err = Database::new().insert(bad.clone()).unwrap_err();
    assert_eq!(err.record(), &bad);
    assert_eq!(err.into_record(), bad);
}
