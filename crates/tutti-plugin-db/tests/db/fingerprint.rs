use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tutti_plugin_db::{FileStamp, Fingerprint, Timestamp};

use crate::support::{fingerprint, stamp, ts};

type Change = fn(&mut Fingerprint);

fn with_companion(mut fp: Fingerprint, name: &str, stamp: FileStamp) -> Fingerprint {
    fp.companions.insert(name.to_owned(), stamp);
    fp
}

#[test]
fn the_same_fingerprint_matches() {
    assert!(fingerprint().matches(&fingerprint()));
}

#[test]
fn each_part_of_the_module_stamp_alone_makes_it_differ() {
    let earlier = fingerprint();
    let changes: [(&str, Change); 6] = [
        ("scheme", |fp| fp.scheme += 1),
        ("size", |fp| fp.module.size += 1),
        ("mtime", |fp| fp.module.modified = Some(ts(1_001))),
        ("ctime", |fp| fp.module.changed = Some(ts(2_001))),
        ("inode", |fp| fp.module.identity = Some(78)),
        ("mtime nanos", |fp| {
            fp.module.modified = Some(Timestamp {
                secs: 1_000,
                nanos: 1,
            })
        }),
    ];
    for (part, change) in changes {
        let mut now = fingerprint();
        change(&mut now);
        assert!(!now.matches(&earlier), "{part} change matched");
        assert!(
            !earlier.matches(&now),
            "{part} change matched the other way"
        );
    }
}

#[test]
fn an_older_dated_binary_of_equal_size_differs_from_the_newer() {
    let mut downgrade = fingerprint();
    downgrade.module.modified = Some(ts(999));
    assert!(!downgrade.matches(&fingerprint()));
}

#[test]
fn a_companion_added_removed_or_changed_makes_it_differ() {
    let plain = fingerprint();
    let with = with_companion(fingerprint(), "Info.plist", stamp());
    assert!(!with.matches(&plain));
    assert!(!plain.matches(&with));
    assert!(with.matches(&with.clone()));

    let mut touched = stamp();
    touched.modified = Some(ts(5));
    assert!(!with_companion(fingerprint(), "Info.plist", touched).matches(&with));
    // The same stamp under another name is another companion.
    assert!(!with_companion(fingerprint(), "Other.plist", stamp()).matches(&with));
}

#[test]
fn an_unknown_mtime_never_matches_even_itself() {
    let mut unknown = fingerprint();
    unknown.module.modified = None;
    assert!(!unknown.matches(&unknown.clone()));
    assert!(!unknown.matches(&fingerprint()));
    assert!(!fingerprint().matches(&unknown));
    // Structural equality still holds, for tests.
    assert_eq!(unknown, unknown.clone());
}

#[test]
fn ctime_and_inode_count_only_where_both_sides_have_them() {
    let mut without = fingerprint();
    without.module.changed = None;
    without.module.identity = None;
    assert!(without.matches(&fingerprint()));
    assert!(fingerprint().matches(&without));
}

#[test]
fn a_timestamp_from_system_time_is_seconds_and_nanos_since_the_epoch() {
    // Every instant in these tests is a multiple of 100 ns: Windows' `SystemTime` cannot hold finer ones.
    let after = UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700);
    assert_eq!(
        Timestamp::from(after),
        Timestamp {
            secs: 1_700_000_000,
            nanos: 123_456_700
        }
    );
    assert_eq!(Timestamp::from(UNIX_EPOCH), Timestamp { secs: 0, nanos: 0 });
}

#[test]
fn a_timestamp_before_the_epoch_has_a_floored_second_and_orders_by_time() {
    // 1.25 s before the epoch is second -2 plus 0.75 s.
    let before = UNIX_EPOCH - Duration::new(1, 250_000_000);
    let t = Timestamp::from(before);
    assert_eq!(
        t,
        Timestamp {
            secs: -2,
            nanos: 750_000_000
        }
    );
    // Exactly 3 s before has no fraction.
    assert_eq!(
        Timestamp::from(UNIX_EPOCH - Duration::from_secs(3)),
        Timestamp { secs: -3, nanos: 0 }
    );
    let times: Vec<SystemTime> = vec![
        before,
        UNIX_EPOCH - Duration::from_millis(1),
        UNIX_EPOCH,
        UNIX_EPOCH + Duration::from_nanos(100),
    ];
    let stamps: Vec<Timestamp> = times.iter().copied().map(Timestamp::from).collect();
    assert!(
        stamps.windows(2).all(|pair| pair[0] < pair[1]),
        "{stamps:?}"
    );
}
