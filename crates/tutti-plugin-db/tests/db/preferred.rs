use tutti_plugin_db::{Database, FailureKind, Format, Status};

use crate::support::{abs, clap_id, contents, failed, file, listed, plugin, record, vst3_id};

fn put(db: &mut Database, record: tutti_plugin_db::FileRecord) {
    db.insert(record).unwrap();
}

#[test]
fn an_unknown_id_resolves_to_none_and_has_no_copies() {
    let db = Database::new();
    assert!(db.preferred(&vst3_id(1)).is_none());
    assert_eq!(db.copies(&vst3_id(1)).count(), 0);
}

#[test]
fn the_portal_folder_order_beats_a_path_comparison() {
    // VST3 on Linux, level Global: folder 2 is /usr/lib64/vst3 and folder 3 is /usr/lib/vst3. Compared as paths,
    // `lib` sorts before `lib64`, so a path tie-break would pick the wrong copy.
    let mut db = Database::new();
    put(
        &mut db,
        listed(
            file("usr/lib/vst3/x.vst3", Format::Vst3, 2, 3),
            &[vst3_id(1)],
        ),
    );
    put(
        &mut db,
        listed(
            file("usr/lib64/vst3/x.vst3", Format::Vst3, 2, 2),
            &[vst3_id(1)],
        ),
    );
    let winner = db.preferred(&vst3_id(1)).unwrap();
    assert_eq!(
        winner.record.unwrap().file.path,
        abs("usr/lib64/vst3/x.vst3")
    );
    let shadowed: Vec<_> = db
        .copies(&vst3_id(1))
        .skip(1)
        .map(|located| located.record.unwrap().file.path.clone())
        .collect();
    assert_eq!(shadowed, [abs("usr/lib/vst3/x.vst3")]);
}

#[test]
fn the_level_decides_before_the_folder_and_an_app_folder_comes_first() {
    let mut db = Database::new();
    // (group, index): application level 3, global 2 folder 1, user 1 folder 6, an app's own folder 0.
    for (name, group, index) in [
        ("app/x.vst3", 3, 1),
        ("global/x.vst3", 2, 1),
        ("user/x.vst3", 1, 6),
        ("mine/x.vst3", 0, 0),
    ] {
        put(
            &mut db,
            listed(file(name, Format::Vst3, group, index), &[vst3_id(1)]),
        );
    }
    let order: Vec<_> = db
        .copies(&vst3_id(1))
        .map(|located| located.record.unwrap().file.path.clone())
        .collect();
    assert_eq!(
        order,
        [
            abs("mine/x.vst3"),
            abs("user/x.vst3"),
            abs("global/x.vst3"),
            abs("app/x.vst3")
        ]
    );
}

#[test]
fn files_of_one_folder_are_ordered_by_path() {
    let mut db = Database::new();
    put(
        &mut db,
        listed(file("d/b.clap", Format::Clap, 1, 1), &[clap_id("x")]),
    );
    put(
        &mut db,
        listed(file("d/a.clap", Format::Clap, 1, 1), &[clap_id("x")]),
    );
    assert_eq!(
        db.preferred(&clap_id("x"))
            .unwrap()
            .record
            .unwrap()
            .file
            .path,
        abs("d/a.clap")
    );
}

#[test]
fn a_failed_or_suspected_copy_does_not_shadow_a_working_one() {
    let mut db = Database::new();
    put(
        &mut db,
        listed(file("global/x.vst3", Format::Vst3, 2, 1), &[vst3_id(1)]),
    );
    put(
        &mut db,
        failed(
            file("user/x.vst3", Format::Vst3, 1, 1),
            FailureKind::Refused,
        ),
    );
    let mut suspected = failed(
        file("mine/x.vst3", Format::Vst3, 0, 0),
        FailureKind::Refused,
    );
    let Status::Failed(failure) = suspected.status else {
        unreachable!()
    };
    suspected.status = Status::Suspected(failure);
    put(&mut db, suspected);
    assert_eq!(
        db.preferred(&vst3_id(1)).unwrap().record.unwrap().file.path,
        abs("global/x.vst3")
    );
    assert_eq!(db.copies(&vst3_id(1)).count(), 1);
    // The failed shadows are still records, found by path.
    assert!(matches!(
        db.get(abs("user/x.vst3")).unwrap().status,
        Status::Failed(_)
    ));
    assert!(matches!(
        db.get(abs("mine/x.vst3")).unwrap().status,
        Status::Suspected(_)
    ));
}

#[test]
fn one_product_in_two_formats_is_two_ids_and_no_duplicates() {
    let mut db = Database::new();
    put(
        &mut db,
        listed(
            file("d/x.clap", Format::Clap, 1, 1),
            &[clap_id("com.x.synth")],
        ),
    );
    put(
        &mut db,
        listed(file("d/x.vst3", Format::Vst3, 1, 1), &[vst3_id(9)]),
    );
    assert_eq!(db.copies(&clap_id("com.x.synth")).count(), 1);
    assert_eq!(db.copies(&vst3_id(9)).count(), 1);
    let formats: Vec<Format> = db
        .plugins()
        .map(|located| located.plugin.id.format())
        .collect();
    assert_eq!(formats, [Format::Clap, Format::Vst3]);
}

#[test]
fn a_file_holding_several_plugins_yields_each_with_its_record() {
    let mut db = Database::new();
    let two = listed(
        file("d/x.clap", Format::Clap, 1, 1),
        &[clap_id("a"), clap_id("b")],
    );
    put(&mut db, two.clone());
    let located: Vec<_> = db.plugins().collect();
    assert_eq!(located.len(), 2);
    assert!(located.iter().all(|l| l.record == Some(&two)));
    assert_eq!(db.preferred(&clap_id("b")).unwrap().plugin.id, clap_id("b"));
}

#[test]
fn an_id_that_leaves_a_file_resolves_to_none_and_is_in_the_replaced_record() {
    let mut db = Database::new();
    put(
        &mut db,
        listed(
            file("d/x.clap", Format::Clap, 1, 1),
            &[clap_id("a"), clap_id("b")],
        ),
    );
    let replaced = db
        .insert(record(
            file("d/x.clap", Format::Clap, 1, 1),
            Status::Listed(contents(vec![plugin(clap_id("a"))])),
        ))
        .unwrap()
        .unwrap();
    assert!(db.preferred(&clap_id("b")).is_none());
    let Status::Listed(old) = replaced.status else {
        panic!("not listed")
    };
    assert!(old.plugins.iter().any(|p| p.id == clap_id("b")));
}

#[test]
fn an_id_that_moves_resolves_to_its_new_path() {
    let mut db = Database::new();
    put(
        &mut db,
        listed(file("old/x.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]),
    );
    db.remove(abs("old/x.vst3"));
    put(
        &mut db,
        listed(file("new/x.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]),
    );
    assert_eq!(
        db.preferred(&vst3_id(1)).unwrap().record.unwrap().file.path,
        abs("new/x.vst3")
    );
}

#[test]
fn the_path_tie_break_is_path_order_not_byte_order() {
    // Component-wise `a` < `a-b`; byte-wise `a-b/z` < `a/z` because `-` sorts before `/`.
    let mut db = Database::new();
    put(
        &mut db,
        listed(file("a-b/z.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]),
    );
    put(
        &mut db,
        listed(file("a/z.vst3", Format::Vst3, 1, 1), &[vst3_id(1)]),
    );
    assert_eq!(
        db.preferred(&vst3_id(1)).unwrap().record.unwrap().file.path,
        abs("a/z.vst3")
    );
}

#[test]
fn the_plugins_that_replace_an_id_are_those_that_say_so() {
    let (old, older, new) = (vst3_id(1), vst3_id(2), vst3_id(3));
    let mut contents = contents(vec![plugin(new.clone()), plugin(vst3_id(4))]);
    contents.plugins[0].replaces = vec![old.clone(), older.clone()];
    let mut db = Database::new();
    put(
        &mut db,
        record(
            file("d/new.vst3", Format::Vst3, 1, 1),
            Status::Listed(contents),
        ),
    );
    for id in [&old, &older] {
        let found: Vec<_> = db.replacements(id).map(|f| &f.plugin.id).collect();
        assert_eq!(found, [&new]);
    }
    assert_eq!(db.replacements(&new).count(), 0);
}
