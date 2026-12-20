//! `to_scan`, `left_unscanned` and `ToScan::forced` over every kind of entry and the table of the policy.

use std::time::Duration;

use tutti_plugin_db::{
    Change, Contents, Crash, Database, Entry, Failure, FailureKind, FileRecord, Found,
    Interruption, IoKind, Lane, MalformedKind, Note, Observation, PluginFile, Status,
};
use tutti_plugin_scan::{
    LeftKind, Policy, Retries, SCANNER, ToScan, Why, cacheable, keep_loaded, left_unscanned,
    to_scan,
};

use crate::support::{abs, contents, file, file_sized, id, ts};

fn row(file: &PluginFile, status: Status) -> FileRecord {
    FileRecord {
        file: file.clone(),
        started: ts(10),
        attempt: id(1),
        scanner: SCANNER,
        status,
    }
}

fn listed(file: &PluginFile) -> FileRecord {
    row(file, Status::Listed(contents()))
}

fn listed_with(file: &PluginFile, flags: u32, notes: Vec<Note>) -> FileRecord {
    row(
        file,
        Status::Listed(Contents {
            factory_flags: flags,
            notes,
            ..contents()
        }),
    )
}

fn failure(kind: FailureKind, attempts: u32) -> Failure {
    Failure {
        kind,
        first: ts(1),
        last: ts(2),
        attempts,
        seen: Vec::new(),
        message: None,
    }
}

fn failed(file: &PluginFile, kind: FailureKind, attempts: u32) -> FileRecord {
    row(file, Status::Failed(failure(kind, attempts)))
}

fn suspected(file: &PluginFile, attempts: u32) -> FileRecord {
    let kind = FailureKind::Crashed(Crash::Signal(11));
    row(file, Status::Suspected(failure(kind, attempts)))
}

/// A suspect note of `len` observations.
fn streak(len: u8) -> Note {
    Note::Suspect(
        (1..=len)
            .map(|n| Observation {
                attempt: id(n),
                at: ts(i64::from(n)),
                kind: FailureKind::Crashed(Crash::Signal(11)),
                lane: Lane::Shared,
            })
            .collect(),
    )
}

fn unchanged(row: FileRecord) -> Entry {
    Entry::Unchanged {
        file: row.file.clone(),
        row,
    }
}

fn moved(row: FileRecord) -> Entry {
    Entry::Moved {
        file: row.file.clone(),
        row,
    }
}

fn changed(row: FileRecord) -> Entry {
    Entry::Changed {
        file: file_sized("a.clap", row.file.format, 1),
        row,
    }
}

fn policy() -> Policy {
    Policy::default()
}

/// What the entries pick, as `(why, lane)`.
fn picked(entries: &[Entry], policy: &Policy) -> Vec<(Why, Lane)> {
    to_scan(entries, policy)
        .map(|item| (item.why, item.lane))
        .collect()
}

fn pick_one(entry: Entry) -> Option<(Why, Lane)> {
    picked(&[entry], &policy()).pop()
}

fn left_of(entry: Entry, policy: &Policy) -> Option<LeftKind> {
    left_unscanned(&[entry], policy)
        .next()
        .map(|(_, kind)| kind)
}

fn name(file: &PluginFile) -> String {
    file.path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

// ---- the table, row by row ---------------------------------------------------------------------------------

#[test]
fn a_new_file_is_scanned_shared() {
    let f = file("a.clap");
    let items: Vec<ToScan> = to_scan(&[Entry::New(f.clone())], &policy()).collect();
    assert_eq!(
        items,
        [ToScan {
            file: f,
            why: Why::New,
            previous: None,
            lane: Lane::Shared,
        }]
    );
}

#[test]
fn a_cacheable_listing_unchanged_or_moved_is_kept() {
    let f = file("a.clap");
    assert_eq!(pick_one(unchanged(listed(&f))), None);
    assert_eq!(pick_one(moved(listed(&f))), None);
    assert_eq!(left_of(unchanged(listed(&f)), &policy()), None);
}

#[test]
fn a_listing_with_a_suspect_note_is_scanned_alone() {
    let f = file("a.clap");
    let row = listed_with(&f, 0, vec![streak(1)]);
    assert_eq!(
        pick_one(unchanged(row.clone())),
        Some((Why::Suspect, Lane::Alone))
    );
    assert_eq!(pick_one(moved(row)), Some((Why::Suspect, Lane::Alone)));
}

#[test]
fn the_suspect_note_of_a_listing_has_a_budget() {
    let f = file("a.clap");
    let row = listed_with(&f, 0, vec![Note::UnloadHung { attempt: id(1) }, streak(3)]);
    assert_eq!(pick_one(unchanged(row)), Some((Why::Suspect, Lane::Alone)));
    let spent = listed_with(&f, 0, vec![streak(4)]);
    assert_eq!(pick_one(unchanged(spent.clone())), None);
    assert_eq!(
        left_of(unchanged(spent), &policy()),
        Some(LeftKind::Suspected { attempts: 4 })
    );
}

#[test]
fn other_notes_of_a_listing_do_not_ask_for_a_scan() {
    let f = file("a.clap");
    let row = listed_with(
        &f,
        0,
        vec![
            Note::UnloadHung { attempt: id(1) },
            Note::UnloadCrashed { attempt: id(2) },
        ],
    );
    assert_eq!(pick_one(unchanged(row)), None);
}

#[test]
fn a_changed_listing_is_scanned_shared() {
    let f = file("a.clap");
    assert_eq!(
        pick_one(changed(listed(&f))),
        Some((Why::Changed, Lane::Shared))
    );
}

#[test]
fn an_uncacheable_listing_is_scanned_in_every_entry_that_has_a_file() {
    let f = file("a.clap");
    // VST3's `kClassesDiscardable`: the host does not cache class information.
    let row = listed_with(&f, 1, Vec::new());
    for entry in [unchanged(row.clone()), moved(row.clone()), changed(row)] {
        assert_eq!(pick_one(entry), Some((Why::Uncacheable, Lane::Shared)));
    }
}

#[test]
fn a_changed_failure_or_suspect_is_a_new_file() {
    let f = file("a.clap");
    assert_eq!(
        pick_one(changed(failed(&f, FailureKind::Refused, 9))),
        Some((Why::Changed, Lane::Shared))
    );
    assert_eq!(
        pick_one(changed(suspected(&f, 9))),
        Some((Why::Changed, Lane::Shared))
    );
}

#[test]
fn a_row_of_another_scanner_is_scanned_again() {
    let f = file("a.clap");
    for row in [
        failed(&f, FailureKind::Refused, 9),
        failed(&f, FailureKind::Crashed(Crash::Signal(11)), 3),
        suspected(&f, 9),
    ] {
        let old = FileRecord {
            scanner: SCANNER + 1,
            ..row
        };
        assert_eq!(
            pick_one(unchanged(old.clone())),
            Some((Why::NewScanner, Lane::Shared))
        );
        assert_eq!(pick_one(moved(old)), Some((Why::NewScanner, Lane::Shared)));
    }
    // A listing of another revision is kept: nothing says it is wrong.
    let old = FileRecord {
        scanner: SCANNER + 1,
        ..listed(&f)
    };
    assert_eq!(pick_one(unchanged(old)), None);
}

#[test]
fn a_failure_is_retried_while_it_is_under_its_kinds_budget() {
    let f = file("a.clap");
    let kinds = [
        (FailureKind::Refused, 2),
        (FailureKind::Malformed(MalformedKind::Descriptor), 1),
        (FailureKind::Incompatible, 1),
        (FailureKind::Io(IoKind::NotFound), 3),
    ];
    for (kind, budget) in kinds {
        for attempts in 1..=budget + 1 {
            let entry = unchanged(failed(&f, kind.clone(), attempts));
            if attempts < budget {
                assert_eq!(
                    pick_one(entry.clone()),
                    Some((Why::Retry { attempts }, Lane::Shared)),
                    "{kind:?} {attempts}"
                );
                assert_eq!(left_of(entry, &policy()), None);
            } else {
                assert_eq!(pick_one(entry.clone()), None, "{kind:?} {attempts}");
                assert_eq!(
                    left_of(entry, &policy()),
                    Some(LeftKind::Failed {
                        kind: kind.clone(),
                        attempts
                    })
                );
            }
        }
    }
}

#[test]
fn a_moved_failure_is_retried_like_an_unchanged_one() {
    let f = file("a.clap");
    assert_eq!(
        pick_one(moved(failed(&f, FailureKind::Refused, 1))),
        Some((Why::Retry { attempts: 1 }, Lane::Shared))
    );
    assert_eq!(pick_one(moved(failed(&f, FailureKind::Refused, 2))), None);
}

#[test]
fn a_confirmed_crash_or_a_system_refusal_is_never_retried() {
    let f = file("a.clap");
    for kind in [
        FailureKind::Crashed(Crash::Signal(11)),
        FailureKind::Crashed(Crash::Exit(1)),
        FailureKind::TimedOut {
            limit: Duration::from_secs(30),
        },
        FailureKind::SystemRefused,
    ] {
        let entry = unchanged(failed(&f, kind.clone(), 1));
        assert_eq!(pick_one(entry.clone()), None, "{kind:?}");
        assert_eq!(
            left_of(entry, &policy()),
            Some(LeftKind::Failed { kind, attempts: 1 })
        );
    }
}

#[test]
fn the_retry_budgets_are_the_policys() {
    let f = file("a.clap");
    let generous = Policy {
        retries: Retries {
            refused: 5,
            ..Retries::default()
        },
        ..policy()
    };
    let entries = [unchanged(failed(&f, FailureKind::Refused, 4))];
    assert_eq!(
        picked(&entries, &generous),
        [(Why::Retry { attempts: 4 }, Lane::Shared)]
    );
    assert_eq!(picked(&entries, &policy()), []);
    let none = Policy {
        retries: Retries {
            refused: 0,
            malformed: 0,
            incompatible: 0,
            io: 0,
        },
        ..policy()
    };
    assert_eq!(
        picked(&[unchanged(failed(&f, FailureKind::Refused, 0))], &none),
        []
    );
}

#[test]
fn a_suspect_is_scanned_alone_while_it_has_attempts_left() {
    let f = file("a.clap");
    for attempts in 1..4 {
        let entry = unchanged(suspected(&f, attempts));
        assert_eq!(pick_one(entry.clone()), Some((Why::Suspect, Lane::Alone)));
        assert_eq!(left_of(entry, &policy()), None);
    }
    for attempts in [4, 5, 40] {
        let entry = unchanged(suspected(&f, attempts));
        assert_eq!(pick_one(entry.clone()), None);
        assert_eq!(
            left_of(entry, &policy()),
            Some(LeftKind::Suspected { attempts })
        );
    }
}

#[test]
fn the_suspect_budget_is_the_policys() {
    let f = file("a.clap");
    let strict = Policy {
        max_suspect_attempts: 1,
        ..policy()
    };
    assert_eq!(picked(&[unchanged(suspected(&f, 1))], &strict), []);
    assert_eq!(
        picked(&[unchanged(suspected(&f, 1))], &policy()),
        [(Why::Suspect, Lane::Alone)]
    );
}

#[test]
fn a_suspect_carries_its_row_to_the_probe() {
    let f = file("a.clap");
    let row = suspected(&f, 1);
    let items: Vec<ToScan> = to_scan(&[unchanged(row.clone())], &policy()).collect();
    assert_eq!(items[0].previous, Some(row));
    assert_eq!(items[0].file, f);
}

#[test]
fn an_interruption_is_a_suspect_like_a_crash() {
    let f = file("a.clap");
    let kind = FailureKind::Interrupted(Interruption::Unknown);
    let row = row(&f, Status::Suspected(failure(kind, 2)));
    assert_eq!(pick_one(unchanged(row)), Some((Why::Suspect, Lane::Alone)));
}

#[test]
fn entries_with_no_file_are_not_the_policys() {
    let f = file("a.clap");
    let row = failed(&f, FailureKind::Refused, 0);
    for entry in [
        Entry::Removed(row.clone()),
        Entry::Unsearched(row.clone()),
        Entry::UnderSkipped(row),
    ] {
        assert_eq!(pick_one(entry.clone()), None);
        assert_eq!(left_of(entry.clone(), &policy()), None);
        assert_eq!(ToScan::forced(&entry), None);
    }
}

// ---- forced, alone_after -----------------------------------------------------------------------------------

#[test]
fn forced_scans_what_the_row_would_leave_alone() {
    let f = file("a.clap");
    let row = failed(&f, FailureKind::Crashed(Crash::Signal(11)), 3);
    for entry in [
        unchanged(row.clone()),
        moved(row.clone()),
        changed(row.clone()),
    ] {
        let item = ToScan::forced(&entry).unwrap();
        assert_eq!((item.why, item.lane), (Why::Forced, Lane::Shared));
        assert_eq!(item.previous, Some(row.clone()));
    }
    let new = ToScan::forced(&Entry::New(f.clone())).unwrap();
    assert_eq!((new.why, new.previous), (Why::Forced, None));
    assert_eq!(new.file, f);
}

#[test]
fn forced_takes_the_found_file_not_the_rows() {
    let entry = changed(listed(&file("a.clap")));
    let Entry::Changed { file, row } = &entry else {
        unreachable!()
    };
    assert_ne!(file, &row.file);
    assert_eq!(ToScan::forced(&entry).unwrap().file, *file);
}

#[test]
fn alone_after_makes_the_same_file_alone_against_the_new_row() {
    let f = file("a.clap");
    let first = ToScan::forced(&Entry::New(f.clone())).unwrap();
    let row = suspected(&f, 1);
    let again = first.clone().alone_after(row.clone());
    assert_eq!(again.lane, Lane::Alone);
    assert_eq!(again.previous, Some(row));
    assert_eq!((again.file, again.why), (first.file, first.why));
}

// ---- functions of their arguments; a database's diff ---------------------------------------------------------

#[test]
fn to_scan_and_left_unscanned_are_functions_of_their_arguments() {
    let entries = [
        Entry::New(file("b.clap")),
        unchanged(failed(&file("a.clap"), FailureKind::Refused, 1)),
        unchanged(suspected(&file("c.clap"), 9)),
    ];
    let first: Vec<ToScan> = to_scan(&entries, &policy()).collect();
    let second: Vec<ToScan> = to_scan(&entries, &policy()).collect();
    assert_eq!(first, second);
    let left = |entries: &[Entry]| {
        left_unscanned(entries, &policy())
            .map(|(row, kind)| (row.file.path.clone(), kind))
            .collect::<Vec<_>>()
    };
    assert_eq!(left(&entries), left(&entries));
    assert_eq!(left(&entries).len(), 1);
}

#[test]
fn picks_come_in_entry_order() {
    let entries = [
        Entry::New(file("b.clap")),
        unchanged(suspected(&file("c.clap"), 1)),
        changed(listed(&file("d.clap"))),
    ];
    assert_eq!(
        picked(&entries, &policy()),
        [
            (Why::New, Lane::Shared),
            (Why::Suspect, Lane::Alone),
            (Why::Changed, Lane::Shared),
        ]
    );
}

#[test]
fn a_database_diff_gives_entries_the_policy_reads_row_for_row() {
    let listed_file = file("listed.clap");
    let refused_file = file("refused.clap");
    let spent_file = file("spent.clap");
    let replaced_file = file("replaced.clap");
    let gone_file = file("gone.clap");
    let mut db = Database::new();
    for row in [
        listed(&listed_file),
        failed(&refused_file, FailureKind::Refused, 1),
        failed(&spent_file, FailureKind::Incompatible, 1),
        listed(&replaced_file),
        failed(&gone_file, FailureKind::Refused, 1),
    ] {
        db.apply(Change::Put(row)).unwrap();
    }
    let found = Found {
        files: vec![
            listed_file,
            refused_file,
            spent_file,
            file_sized("replaced.clap", tutti_plugin_db::Format::Clap, 1),
            file("fresh.clap"),
        ],
        skipped: Vec::new(),
        searched: vec![abs("")],
    };
    let entries = db.diff(found);
    let mut picks: Vec<(String, Why)> = to_scan(&entries, &policy())
        .map(|item| (name(&item.file), item.why))
        .collect();
    picks.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        picks,
        [
            ("fresh.clap".to_owned(), Why::New),
            ("refused.clap".to_owned(), Why::Retry { attempts: 1 }),
            ("replaced.clap".to_owned(), Why::Changed),
        ]
    );
    let left: Vec<(String, LeftKind)> = left_unscanned(&entries, &policy())
        .map(|(row, kind)| (name(&row.file), kind))
        .collect();
    assert_eq!(
        left,
        [(
            "spent.clap".to_owned(),
            LeftKind::Failed {
                kind: FailureKind::Incompatible,
                attempts: 1
            }
        )]
    );
    // `gone.clap` is not the policy's: the diff calls it removed.
    assert!(
        entries
            .iter()
            .any(|e| matches!(e, Entry::Removed(r) if r.file.path == abs("gone.clap")))
    );
}

// ---- what a row says of its cache and its module -----------------------------------------------------------

#[test]
fn the_factory_flags_are_vst3s() {
    let f = file("a.clap");
    // ipluginbase.h: kClassesDiscardable = 1 << 0, kLicenseCheck = 1 << 1, kComponentNonDiscardable = 1 << 3,
    // kUnicode = 1 << 4.
    assert!(cacheable(&listed_with(&f, 0, Vec::new())));
    assert!(!cacheable(&listed_with(&f, 1, Vec::new())));
    assert!(cacheable(&listed_with(&f, 0b1_0010, Vec::new())));
    assert!(keep_loaded(&listed_with(&f, 8, Vec::new())));
    assert!(!keep_loaded(&listed_with(&f, 0b1_0111, Vec::new())));
    assert!(!keep_loaded(&listed_with(&f, 0, Vec::new())));
}

#[test]
fn a_row_with_no_listing_has_no_factory() {
    let f = file("a.clap");
    assert!(!keep_loaded(&failed(&f, FailureKind::Refused, 1)));
    assert!(cacheable(&failed(&f, FailureKind::Refused, 1)));
}
