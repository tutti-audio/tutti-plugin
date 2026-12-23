use tutti_plugin_db::{
    Database, DiffEntry, FailureKind, FileRecord, Format, IoKind, PluginFile, SearchResult,
    Skipped, SkippedKind,
};

use crate::support::{abs, failed, file, listed, vst3_id};

fn db_of(records: Vec<FileRecord>) -> Database {
    Database::try_from(records).unwrap()
}

/// A search that walked these folders and found these files.
fn search(files: Vec<PluginFile>, folders: &[&str]) -> SearchResult {
    SearchResult {
        files,
        skipped: Vec::new(),
        folders: folders.iter().map(|folder| abs(folder)).collect(),
    }
}

fn kinds(entries: &[DiffEntry]) -> Vec<&'static str> {
    entries
        .iter()
        .map(|entry| match entry {
            DiffEntry::New(_) => "new",
            DiffEntry::Changed { .. } => "changed",
            DiffEntry::Unchanged { .. } => "unchanged",
            DiffEntry::Moved { .. } => "moved",
            DiffEntry::Removed(_) => "removed",
            DiffEntry::NotSearched(_) => "unsearched",
            DiffEntry::InSkippedFolder(_) => "under-skipped",
            _ => unreachable!("a new kind of entry needs a case"),
        })
        .collect()
}

/// A file found under the folder `d`, however deep.
fn deep(path: &str) -> PluginFile {
    let mut file = vst3(path);
    file.folder.path = abs("d");
    file
}

fn vst3(path: &str) -> PluginFile {
    file(path, Format::Vst3, 1, 1)
}

#[test]
fn a_file_with_no_record_is_new_and_an_empty_search_over_an_empty_db_is_empty() {
    assert!(SearchResult::default().diff(&Database::new()).is_empty());
    let entries = search(vec![vst3("d/a.vst3")], &["d"]).diff(&Database::new());
    assert_eq!(entries, [DiffEntry::New(vst3("d/a.vst3"))]);
}

#[test]
fn a_matching_fingerprint_is_unchanged_whatever_the_record_holds() {
    let records = vec![
        listed(vst3("d/a.vst3"), &[vst3_id(1)]),
        failed(vst3("d/b.vst3"), FailureKind::Refused),
    ];
    let db = db_of(records.clone());
    let entries = search(vec![vst3("d/a.vst3"), vst3("d/b.vst3")], &["d"]).diff(&db);
    assert_eq!(kinds(&entries), ["unchanged", "unchanged"]);
    let DiffEntry::Unchanged { record, .. } = &entries[1] else {
        unreachable!()
    };
    assert_eq!(*record, records[1]);
}

#[test]
fn a_fingerprint_that_does_not_match_is_changed() {
    let db = db_of(vec![
        listed(vst3("d/a.vst3"), &[vst3_id(1)]),
        failed(vst3("d/b.vst3"), FailureKind::Refused),
    ]);
    let mut newer = vst3("d/a.vst3");
    newer.fingerprint.module.size += 1;
    // An unknown mtime never matches, not even the record it was read for.
    let mut unknown = vst3("d/b.vst3");
    unknown.fingerprint.module.modified = None;
    let entries = search(vec![newer, unknown], &["d"]).diff(&db);
    assert_eq!(kinds(&entries), ["changed", "changed"]);
}

#[test]
fn a_file_found_as_another_format_is_changed() {
    let db = db_of(vec![listed(
        file("d/a.x", Format::Clap, 1, 1),
        &[crate::support::clap_id("a")],
    )]);
    let entries = search(vec![file("d/a.x", Format::Vst3, 1, 1)], &["d"]).diff(&db);
    assert_eq!(kinds(&entries), ["changed"]);
}

#[test]
fn a_matching_file_found_elsewhere_is_moved_and_the_record_moved_to_it_has_the_new_place() {
    let record = listed(vst3("d/a.vst3"), &[vst3_id(1)]);
    let db = db_of(vec![record.clone()]);

    let mut reranked = vst3("d/a.vst3");
    reranked.folder.group = 0;
    let mut relinked = vst3("d/a.vst3");
    relinked.load_path = abs("other/a.vst3");
    for file in [reranked, relinked] {
        let entries = search(vec![file.clone()], &["d"]).diff(&db);
        assert_eq!(kinds(&entries), ["moved"]);
        let DiffEntry::Moved {
            file: found,
            record: old,
        } = &entries[0]
        else {
            panic!("not moved")
        };
        assert_eq!(old, &record);
        let put = old.moved_to(found);
        assert_eq!(put.file.folder, file.folder);
        assert_eq!(put.file.load_path, file.load_path);
        // Everything else of the record is kept.
        assert_eq!(put.status, record.status);
        assert_eq!(put.attempt, record.attempt);
        assert_eq!(put.file.fingerprint, record.file.fingerprint);
        // Applying it leaves a database whose next diff is quiet.
        let mut applied = db.clone();
        applied.insert(put).unwrap();
        assert_eq!(
            kinds(&search(vec![file], &["d"]).diff(&applied)),
            ["unchanged"]
        );
    }
}

#[test]
fn a_record_not_found_under_a_searched_folder_is_removed_and_removing_its_path_empties_the_database()
 {
    let db = db_of(vec![listed(vst3("d/a.vst3"), &[vst3_id(1)])]);
    let entries = search(Vec::new(), &["d"]).diff(&db);
    assert_eq!(kinds(&entries), ["removed"]);
    let DiffEntry::Removed(gone) = &entries[0] else {
        panic!("not removed")
    };
    assert_eq!(gone.file.path, abs("d/a.vst3"));
    let mut applied = db.clone();
    assert_eq!(applied.remove(&gone.file.path).as_ref(), Some(gone));
    assert!(applied.is_empty());
}

#[test]
fn a_record_whose_folder_was_not_searched_is_kept() {
    let db = db_of(vec![failed(vst3("mnt/a.vst3"), FailureKind::Refused)]);
    let entries = search(Vec::new(), &["d"]).diff(&db);
    assert_eq!(kinds(&entries), ["unsearched"]);
}

#[test]
fn a_record_below_a_skipped_directory_is_kept() {
    let db = db_of(vec![
        listed(deep("d/vendor/a.vst3"), &[vst3_id(1)]),
        listed(deep("d/other/b.vst3"), &[vst3_id(2)]),
        listed(deep("d/vendor2/c.vst3"), &[vst3_id(3)]),
    ]);
    for kind in [
        SkippedKind::Unreadable(IoKind::PermissionDenied),
        SkippedKind::TooDeep,
        SkippedKind::FolderMissing,
    ] {
        let mut found = search(Vec::new(), &["d"]);
        found.skipped.push(Skipped {
            path: abs("d/vendor"),
            kind,
        });
        let entries = found.diff(&db);
        // A prefix is a whole component: `vendor2` is not below `vendor`.
        assert_eq!(
            kinds(&entries),
            ["removed", "under-skipped", "removed"],
            "{kind:?}"
        );
        assert_eq!(entries[1].path(), abs("d/vendor/a.vst3"));
    }
}

#[test]
fn a_skipped_file_that_hides_nothing_does_not_keep_a_record() {
    let db = db_of(vec![listed(vst3("d/a.vst3"), &[vst3_id(1)])]);
    for kind in [
        SkippedKind::Dangling,
        SkippedKind::NoModuleForArch,
        SkippedKind::NotUtf8,
    ] {
        let mut found = search(Vec::new(), &["d"]);
        found.skipped.push(Skipped {
            path: abs("d/a.vst3"),
            kind,
        });
        assert_eq!(kinds(&found.diff(&db)), ["removed"], "{kind:?}");
    }
}

#[test]
fn a_record_below_a_dangling_link_is_kept() {
    // `~/.vst3/External -> /drive/VST3`, with the drive unplugged.
    let mut file = vst3("drive/VST3/a.vst3");
    file.load_path = abs("home/u/.vst3/External/a.vst3");
    file.folder.path = abs("home/u/.vst3");
    let db = db_of(vec![failed(file, FailureKind::Refused)]);
    let mut found = search(Vec::new(), &["home/u/.vst3"]);
    found.skipped.push(Skipped {
        path: abs("home/u/.vst3/External"),
        kind: SkippedKind::Dangling,
    });
    assert_eq!(kinds(&found.diff(&db)), ["under-skipped"]);
}

#[test]
fn the_skipped_file_itself_keeps_its_record() {
    let db = db_of(vec![listed(vst3("d/a.vst3"), &[vst3_id(1)])]);
    let mut found = search(Vec::new(), &["d"]);
    found.skipped.push(Skipped {
        path: abs("d/a.vst3"),
        kind: SkippedKind::Unreadable(IoKind::Other),
    });
    assert_eq!(kinds(&found.diff(&db)), ["under-skipped"]);
}

#[test]
fn entries_come_in_path_order_one_per_path() {
    let db = db_of(vec![
        listed(vst3("d/b.vst3"), &[vst3_id(1)]),
        listed(vst3("d/d.vst3"), &[vst3_id(2)]),
        listed(vst3("e/f.vst3"), &[vst3_id(3)]),
    ]);
    let entries = search(
        vec![vst3("d/c.vst3"), vst3("d/d.vst3"), vst3("d/a.vst3")],
        &["d"],
    )
    .diff(&db);
    let paths: Vec<_> = entries
        .iter()
        .map(|entry| entry.path().to_owned())
        .collect();
    assert_eq!(
        paths,
        [
            abs("d/a.vst3"),
            abs("d/b.vst3"),
            abs("d/c.vst3"),
            abs("d/d.vst3"),
            abs("e/f.vst3")
        ]
    );
    assert_eq!(
        kinds(&entries),
        ["new", "removed", "new", "unchanged", "unsearched"]
    );
}

#[test]
fn diff_is_a_function_of_its_arguments_and_leaves_the_db_alone() {
    let db = db_of(vec![
        listed(vst3("d/a.vst3"), &[vst3_id(1)]),
        failed(vst3("d/b.vst3"), FailureKind::Refused),
    ]);
    let before = db.clone();
    let mut found = search(vec![vst3("d/b.vst3"), vst3("d/c.vst3")], &["d"]);
    found.skipped.push(Skipped {
        path: abs("x"),
        kind: SkippedKind::Dangling,
    });
    assert_eq!(found.clone().diff(&db), found.diff(&db));
    assert_eq!(db, before);
}

/// `~/.vst3 -> /data/vst3`: the record's canonical path is under `data`, the route the search walked under `home`.
fn symlinked(name: &str) -> FileRecord {
    let mut file = vst3(&format!("data/vst3/{name}"));
    file.load_path = abs(&format!("home/u/.vst3/{name}"));
    file.folder.path = abs("home/u/.vst3");
    listed(file, &[vst3_id(1)])
}

#[test]
fn a_record_under_a_symlinked_folder_is_kept_when_the_walked_route_was_skipped() {
    let db = db_of(vec![symlinked("Vendor/x.vst3"), symlinked("Other/y.vst3")]);
    for kind in [
        SkippedKind::Unreadable(IoKind::PermissionDenied),
        SkippedKind::TooDeep,
    ] {
        let mut found = search(Vec::new(), &["home/u/.vst3"]);
        // The search met the directory by the walked route, not the canonical one.
        found.skipped.push(Skipped {
            path: abs("home/u/.vst3/Vendor"),
            kind,
        });
        let entries = found.diff(&db);
        assert_eq!(kinds(&entries), ["removed", "under-skipped"], "{kind:?}");
        assert_eq!(entries[1].path(), abs("data/vst3/Vendor/x.vst3"));
    }
    // Without the skipped entry the same records are gone.
    assert_eq!(
        kinds(&search(Vec::new(), &["home/u/.vst3"]).diff(&db)),
        ["removed", "removed"]
    );
}

#[test]
fn a_skipped_canonical_path_still_protects_a_record_by_its_canonical_path() {
    let db = db_of(vec![symlinked("Vendor/x.vst3")]);
    let mut found = search(Vec::new(), &["home/u/.vst3"]);
    found.skipped.push(Skipped {
        path: abs("data/vst3/Vendor"),
        kind: SkippedKind::TooDeep,
    });
    assert_eq!(kinds(&found.diff(&db)), ["under-skipped"]);
}
