use super::*;
use tutti_plugin_types::{ErrorKind, Exit, ExitCause, ParamId, ValueMark};
use tutti_units::Normalized;

fn value(id: u32, of: f64) -> Report {
    Report::Notice(Notice::Edit {
        id: ParamId::new(id),
        kind: EditKind::Value(Normalized::new(of).expect("in range")),
    })
}

fn gesture(id: u32, kind: EditKind) -> Report {
    Report::Notice(Notice::Edit {
        id: ParamId::new(id),
        kind,
    })
}

fn all(queue: &ReportQueue) -> Vec<Report> {
    std::iter::from_fn(|| queue.lock_queued().pop_report()).collect()
}

fn exit() -> Exit {
    Exit::new(None, ExitCause::Exited)
}

#[test]
fn a_later_value_replaces_the_one_before_it_within_its_gesture() {
    let queue = ReportQueue::default();
    for report in [
        value(1, 0.1),
        value(2, 0.2),
        value(1, 0.3),
        gesture(1, EditKind::Begin),
        value(1, 0.4),
        value(1, 0.5),
        gesture(1, EditKind::End),
        value(1, 0.6),
    ] {
        queue.push(report);
    }
    assert_eq!(
        all(&queue),
        [
            value(2, 0.2),
            value(1, 0.3),
            gesture(1, EditKind::Begin),
            value(1, 0.5),
            gesture(1, EditKind::End),
            value(1, 0.6),
        ]
    );
}

/// However much comes while nothing is read, the stream stays small and only markers and
/// requests to clear are dropped.
#[test]
fn a_flood_drops_markers_and_counts_them_and_nothing_else() {
    let queue = ReportQueue::default();
    queue.push(Report::Notice(Notice::PortsRenamed));
    for step in 0..10_000_u32 {
        queue.push(gesture(1, EditKind::Begin));
        queue.push(value(1, f64::from(step % 100) / 100.0));
        queue.push(gesture(1, EditKind::End));
        queue.push(Report::ValuesTaken(ValueMark::new(u64::from(step))));
        queue.push(Report::ValuesRead {
            at: ValueMark::new(u64::from(step)),
            values: Ok(Vec::new()),
        });
    }
    let why = tutti_plugin_types::RestartReasons::LATENCY;
    queue.push(Report::Notice(Notice::Restart(why)));
    queue.push(Report::Ended(exit()));

    let lost = queue.losses();
    assert!(lost.total() > 0);
    let reports = all(&queue);
    assert!(reports.len() < 3 * MAX_MARKER_REPORTS, "{}", reports.len());
    let count = |is: fn(&Report) -> bool| reports.iter().filter(|r| is(r)).count();
    // One where the losses began, and one after the latest of them.
    assert_eq!(count(|r| matches!(r, Report::Lost(_))), 2);
    assert_eq!(count(|r| matches!(r, Report::ValuesRead { .. })), 1);
    assert!(reports.contains(&Report::Notice(Notice::PortsRenamed)));
    assert!(reports.contains(&Report::Notice(Notice::Restart(why))));
    assert!(reports.contains(&Report::ValuesTaken(ValueMark::new(9_999))));
    // The last value, whose gesture's markers were dropped.
    assert!(reports.contains(&value(1, 0.99)), "{reports:?}");
    assert_eq!(reports.last(), Some(&Report::Ended(exit())));
}

#[test]
fn a_reading_that_failed_keeps_the_last_values_read() {
    let queue = ReportQueue::default();
    let reading = |at, values| Report::ValuesRead {
        at: ValueMark::new(at),
        values,
    };
    let failed = || Err(tutti_plugin_types::Error::new(ErrorKind::Gone, "gone"));
    queue.push(reading(1, Ok(Vec::new())));
    queue.push(reading(2, failed()));
    queue.push(reading(3, failed()));
    assert_eq!(
        all(&queue),
        [reading(1, Ok(Vec::new())), reading(3, failed())]
    );

    queue.push(reading(4, Ok(Vec::new())));
    queue.push(reading(5, failed()));
    queue.push(reading(6, Ok(Vec::new())));
    assert_eq!(all(&queue), [reading(6, Ok(Vec::new()))]);
}

/// A loss is counted after what it cut, not where an earlier one is counted.
#[test]
fn a_loss_is_told_after_what_it_cut() {
    let queue = ReportQueue::default();
    queue.push(Report::Lost(Losses::lost(1)));
    queue.push(gesture(1, EditKind::Begin));
    queue.push(Report::Lost(Losses::lost(2)));
    assert_eq!(
        all(&queue),
        [
            Report::Lost(Losses::lost(1)),
            gesture(1, EditKind::Begin),
            Report::Lost(Losses::lost(2))
        ]
    );
}

#[test]
fn losses_that_do_not_stop_leave_the_first_of_them_where_it_is() {
    let queue = ReportQueue::default();
    queue.push(Report::Lost(Losses::lost(1)));
    queue.push(gesture(1, EditKind::Begin));
    queue.push(Report::Lost(Losses::lost(2)));
    queue.push(gesture(2, EditKind::Begin));
    queue.push(Report::Lost(Losses::lost(4)));
    assert_eq!(
        all(&queue),
        [
            Report::Lost(Losses::lost(1)),
            gesture(1, EditKind::Begin),
            gesture(2, EditKind::Begin),
            Report::Lost(Losses::lost(6))
        ]
    );
}

#[test]
fn nothing_follows_the_close() {
    let queue = ReportQueue::default();
    queue.push(Report::ValuesTaken(ValueMark::new(1)));
    queue.close();
    queue.push(Report::ValuesTaken(ValueMark::new(2)));
    assert_eq!(all(&queue), [Report::ValuesTaken(ValueMark::new(1))]);
}

#[test]
fn every_tail_comes_back_from_its_number() {
    for tail in [
        Tail::Unknown,
        Tail::None,
        Tail::Unbounded,
        Tail::Finite(Samples::new(0)),
        Tail::Finite(Samples::new(48_000)),
    ] {
        assert_eq!(decode_tail(encode_tail(tail)), tail);
    }
}

#[test]
fn a_value_before_a_group_of_edits_is_not_replaced_by_one_in_it() {
    let queue = ReportQueue::default();
    let group = |notice| Report::Notice(notice);
    for report in [
        value(1, 0.1),
        group(Notice::EditGroupBegin),
        value(1, 0.2),
        group(Notice::EditGroupEnd),
    ] {
        queue.push(report);
    }
    assert_eq!(
        all(&queue),
        [
            value(1, 0.1),
            group(Notice::EditGroupBegin),
            value(1, 0.2),
            group(Notice::EditGroupEnd),
        ]
    );
}
