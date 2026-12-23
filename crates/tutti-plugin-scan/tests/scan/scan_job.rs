//! `scan_jobs`, `given_up` and `ScanJob::rescan` over every kind of entry and the table of the policy.

use std::time::Duration;

use tutti_plugin_db::{
    Contents, Crash, Database, DiffEntry, Failure, FailureKind, FileRecord, Interruption, IoKind,
    MalformedKind, Note, Observation, PluginFile, SearchResult, Status,
};
use tutti_plugin_scan::{
    GivenUp, Policy, Reason, Retries, SCANNER_VERSION, ScanJob, cacheable, given_up, keep_loaded,
    scan_jobs,
};

use crate::support::{abs, contents, file, file_sized, id, ts};

fn record(file: &PluginFile, status: Status) -> FileRecord {
    FileRecord {
        file: file.clone(),
        started: ts(10),
        attempt: id(1),
        scanner_version: SCANNER_VERSION,
        status,
    }
}

fn listed(file: &PluginFile) -> FileRecord {
    record(file, Status::Listed(contents()))
}

fn listed_with(file: &PluginFile, flags: u32, notes: Vec<Note>) -> FileRecord {
    record(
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
        observations: Vec::new(),
        message: None,
    }
}

fn failed(file: &PluginFile, kind: FailureKind, attempts: u32) -> FileRecord {
    record(file, Status::Failed(failure(kind, attempts)))
}

fn suspected(file: &PluginFile, attempts: u32) -> FileRecord {
    let kind = FailureKind::Crashed(Crash::Signal(11));
    record(file, Status::Suspected(failure(kind, attempts)))
}

/// A suspect note of `len` observations.
fn streak(len: u8) -> Note {
    Note::Suspect(
        (1..=len)
            .map(|n| Observation {
                attempt: id(n),
                at: ts(i64::from(n)),
                kind: FailureKind::Crashed(Crash::Signal(11)),
                alone: false,
            })
            .collect(),
    )
}

fn unchanged(record: FileRecord) -> DiffEntry {
    DiffEntry::Unchanged {
        file: record.file.clone(),
        record,
    }
}

fn moved(record: FileRecord) -> DiffEntry {
    DiffEntry::Moved {
        file: record.file.clone(),
        record,
    }
}

fn changed(record: FileRecord) -> DiffEntry {
    DiffEntry::Changed {
        file: file_sized("a.clap", record.file.format, 1),
        record,
    }
}

fn policy() -> Policy {
    Policy::default()
}

/// What the entries pick, as `(reason, alone)`.
fn picked(entries: &[DiffEntry], policy: &Policy) -> Vec<(Reason, bool)> {
    scan_jobs(entries, policy)
        .map(|item| (item.reason, item.alone))
        .collect()
}

fn pick_one(entry: DiffEntry) -> Option<(Reason, bool)> {
    picked(&[entry], &policy()).pop()
}

fn given_up_of(entry: DiffEntry, policy: &Policy) -> Option<GivenUp> {
    given_up(&[entry], policy).next().map(|(_, kind)| kind)
}

fn name(file: &PluginFile) -> String {
    file.path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

// ---- the table, record by record ---------------------------------------------------------------------------------

#[test]
fn a_new_file_is_scanned_shared() {
    let f = file("a.clap");
    let items: Vec<ScanJob> = scan_jobs(&[DiffEntry::New(f.clone())], &policy()).collect();
    assert_eq!(
        items,
        [ScanJob {
            file: f,
            reason: Reason::New,
            previous: None,
            alone: false,
        }]
    );
}

#[test]
fn a_cacheable_listing_unchanged_or_moved_is_kept() {
    let f = file("a.clap");
    assert_eq!(pick_one(unchanged(listed(&f))), None);
    assert_eq!(pick_one(moved(listed(&f))), None);
    assert_eq!(given_up_of(unchanged(listed(&f)), &policy()), None);
}

#[test]
fn a_listing_with_a_suspect_note_is_scanned_alone() {
    let f = file("a.clap");
    let record = listed_with(&f, 0, vec![streak(1)]);
    assert_eq!(
        pick_one(unchanged(record.clone())),
        Some((Reason::Suspect, true))
    );
    assert_eq!(pick_one(moved(record)), Some((Reason::Suspect, true)));
}

#[test]
fn the_suspect_note_of_a_listing_has_a_budget() {
    let f = file("a.clap");
    let record = listed_with(&f, 0, vec![Note::UnloadHung { attempt: id(1) }, streak(3)]);
    assert_eq!(pick_one(unchanged(record)), Some((Reason::Suspect, true)));
    let spent = listed_with(&f, 0, vec![streak(4)]);
    assert_eq!(pick_one(unchanged(spent.clone())), None);
    assert_eq!(
        given_up_of(unchanged(spent), &policy()),
        Some(GivenUp::Suspected { attempts: 4 })
    );
}

#[test]
fn other_notes_of_a_listing_do_not_ask_for_a_scan() {
    let f = file("a.clap");
    let record = listed_with(
        &f,
        0,
        vec![
            Note::UnloadHung { attempt: id(1) },
            Note::UnloadCrashed { attempt: id(2) },
        ],
    );
    assert_eq!(pick_one(unchanged(record)), None);
}

#[test]
fn a_changed_listing_is_scanned_shared() {
    let f = file("a.clap");
    assert_eq!(
        pick_one(changed(listed(&f))),
        Some((Reason::Changed, false))
    );
}

#[test]
fn an_uncacheable_listing_is_scanned_in_every_entry_that_has_a_file() {
    let f = file("a.clap");
    // VST3's `kClassesDiscardable`: the host does not cache class information.
    let record = listed_with(&f, 1, Vec::new());
    for entry in [
        unchanged(record.clone()),
        moved(record.clone()),
        changed(record),
    ] {
        assert_eq!(pick_one(entry), Some((Reason::Uncacheable, false)));
    }
}

#[test]
fn a_changed_failure_or_suspect_is_a_new_file() {
    let f = file("a.clap");
    assert_eq!(
        pick_one(changed(failed(&f, FailureKind::Refused, 9))),
        Some((Reason::Changed, false))
    );
    assert_eq!(
        pick_one(changed(suspected(&f, 9))),
        Some((Reason::Changed, false))
    );
}

#[test]
fn a_record_of_another_scanner_is_scanned_again() {
    let f = file("a.clap");
    for record in [
        failed(&f, FailureKind::Refused, 9),
        failed(&f, FailureKind::Crashed(Crash::Signal(11)), 3),
        suspected(&f, 9),
    ] {
        let old = FileRecord {
            scanner_version: SCANNER_VERSION + 1,
            ..record
        };
        assert_eq!(
            pick_one(unchanged(old.clone())),
            Some((Reason::NewScanner, false))
        );
        assert_eq!(pick_one(moved(old)), Some((Reason::NewScanner, false)));
    }
    // A listing of another revision is kept: nothing says it is wrong.
    let old = FileRecord {
        scanner_version: SCANNER_VERSION + 1,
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
                    Some((Reason::Retry { attempts }, false)),
                    "{kind:?} {attempts}"
                );
                assert_eq!(given_up_of(entry, &policy()), None);
            } else {
                assert_eq!(pick_one(entry.clone()), None, "{kind:?} {attempts}");
                assert_eq!(
                    given_up_of(entry, &policy()),
                    Some(GivenUp::Failed {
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
        Some((Reason::Retry { attempts: 1 }, false))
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
            given_up_of(entry, &policy()),
            Some(GivenUp::Failed { kind, attempts: 1 })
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
        [(Reason::Retry { attempts: 4 }, false)]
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
        assert_eq!(pick_one(entry.clone()), Some((Reason::Suspect, true)));
        assert_eq!(given_up_of(entry, &policy()), None);
    }
    for attempts in [4, 5, 40] {
        let entry = unchanged(suspected(&f, attempts));
        assert_eq!(pick_one(entry.clone()), None);
        assert_eq!(
            given_up_of(entry, &policy()),
            Some(GivenUp::Suspected { attempts })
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
        [(Reason::Suspect, true)]
    );
}

#[test]
fn a_suspect_carries_its_record_to_the_probe() {
    let f = file("a.clap");
    let record = suspected(&f, 1);
    let items: Vec<ScanJob> = scan_jobs(&[unchanged(record.clone())], &policy()).collect();
    assert_eq!(items[0].previous, Some(record));
    assert_eq!(items[0].file, f);
}

#[test]
fn an_interruption_is_a_suspect_like_a_crash() {
    let f = file("a.clap");
    let kind = FailureKind::Interrupted(Interruption::Unknown);
    let record = record(&f, Status::Suspected(failure(kind, 2)));
    assert_eq!(pick_one(unchanged(record)), Some((Reason::Suspect, true)));
}

#[test]
fn entries_with_no_file_are_not_the_policys() {
    let f = file("a.clap");
    let record = failed(&f, FailureKind::Refused, 0);
    for entry in [
        DiffEntry::Removed(record.clone()),
        DiffEntry::NotSearched(record.clone()),
        DiffEntry::InSkippedFolder(record),
    ] {
        assert_eq!(pick_one(entry.clone()), None);
        assert_eq!(given_up_of(entry.clone(), &policy()), None);
        assert_eq!(ScanJob::rescan(&entry), None);
    }
}

// ---- rescan, retry_alone -----------------------------------------------------------------------------------

#[test]
fn rescan_scans_what_the_record_would_leave_alone() {
    let f = file("a.clap");
    let record = failed(&f, FailureKind::Crashed(Crash::Signal(11)), 3);
    for entry in [
        unchanged(record.clone()),
        moved(record.clone()),
        changed(record.clone()),
    ] {
        let item = ScanJob::rescan(&entry).unwrap();
        assert_eq!((item.reason, item.alone), (Reason::Rescan, false));
        assert_eq!(item.previous, Some(record.clone()));
    }
    let new = ScanJob::rescan(&DiffEntry::New(f.clone())).unwrap();
    assert_eq!((new.reason, new.previous), (Reason::Rescan, None));
    assert_eq!(new.file, f);
}

#[test]
fn rescan_takes_the_found_file_not_the_records() {
    let entry = changed(listed(&file("a.clap")));
    let DiffEntry::Changed { file, record } = &entry else {
        unreachable!()
    };
    assert_ne!(file, &record.file);
    assert_eq!(ScanJob::rescan(&entry).unwrap().file, *file);
}

#[test]
fn retry_alone_makes_the_same_file_alone_against_the_new_record() {
    let f = file("a.clap");
    let first = ScanJob::rescan(&DiffEntry::New(f.clone())).unwrap();
    let record = suspected(&f, 1);
    let again = first.clone().retry_alone(record.clone());
    assert!(again.alone);
    assert_eq!(again.previous, Some(record));
    assert_eq!((again.file, again.reason), (first.file, first.reason));
}

// ---- functions of their arguments; a database's diff ---------------------------------------------------------

#[test]
fn scan_jobs_and_given_up_are_functions_of_their_arguments() {
    let entries = [
        DiffEntry::New(file("b.clap")),
        unchanged(failed(&file("a.clap"), FailureKind::Refused, 1)),
        unchanged(suspected(&file("c.clap"), 9)),
    ];
    let first: Vec<ScanJob> = scan_jobs(&entries, &policy()).collect();
    let second: Vec<ScanJob> = scan_jobs(&entries, &policy()).collect();
    assert_eq!(first, second);
    let left = |entries: &[DiffEntry]| {
        given_up(entries, &policy())
            .map(|(record, kind)| (record.file.path.clone(), kind))
            .collect::<Vec<_>>()
    };
    assert_eq!(left(&entries), left(&entries));
    assert_eq!(left(&entries).len(), 1);
}

#[test]
fn picks_come_in_entry_order() {
    let entries = [
        DiffEntry::New(file("b.clap")),
        unchanged(suspected(&file("c.clap"), 1)),
        changed(listed(&file("d.clap"))),
    ];
    assert_eq!(
        picked(&entries, &policy()),
        [
            (Reason::New, false),
            (Reason::Suspect, true),
            (Reason::Changed, false),
        ]
    );
}

#[test]
fn a_database_diff_gives_entries_the_policy_reads_record_for_record() {
    let listed_file = file("listed.clap");
    let refused_file = file("refused.clap");
    let spent_file = file("spent.clap");
    let replaced_file = file("replaced.clap");
    let gone_file = file("gone.clap");
    let mut db = Database::new();
    for record in [
        listed(&listed_file),
        failed(&refused_file, FailureKind::Refused, 1),
        failed(&spent_file, FailureKind::Incompatible, 1),
        listed(&replaced_file),
        failed(&gone_file, FailureKind::Refused, 1),
    ] {
        db.insert(record).unwrap();
    }
    let result = SearchResult {
        files: vec![
            listed_file,
            refused_file,
            spent_file,
            file_sized("replaced.clap", tutti_plugin_db::Format::Clap, 1),
            file("fresh.clap"),
        ],
        skipped: Vec::new(),
        folders: vec![abs("")],
    };
    let entries = result.diff(&db);
    let mut picks: Vec<(String, Reason)> = scan_jobs(&entries, &policy())
        .map(|item| (name(&item.file), item.reason))
        .collect();
    picks.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        picks,
        [
            ("fresh.clap".to_owned(), Reason::New),
            ("refused.clap".to_owned(), Reason::Retry { attempts: 1 }),
            ("replaced.clap".to_owned(), Reason::Changed),
        ]
    );
    let left: Vec<(String, GivenUp)> = given_up(&entries, &policy())
        .map(|(record, kind)| (name(&record.file), kind))
        .collect();
    assert_eq!(
        left,
        [(
            "spent.clap".to_owned(),
            GivenUp::Failed {
                kind: FailureKind::Incompatible,
                attempts: 1
            }
        )]
    );
    // `gone.clap` is not the policy's: the diff calls it removed.
    assert!(
        entries
            .iter()
            .any(|e| matches!(e, DiffEntry::Removed(r) if r.file.path == abs("gone.clap")))
    );
}

// ---- what a record says of its cache and its module -----------------------------------------------------------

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
fn a_record_with_no_listing_has_no_factory() {
    let f = file("a.clap");
    assert!(!keep_loaded(&failed(&f, FailureKind::Refused, 1)));
    assert!(cacheable(&failed(&f, FailureKind::Refused, 1)));
}
