use std::sync::atomic::Ordering;

use tutti_plugin_types::turn_table::{Cell, Cells};

use super::*;

fn value(value: f64) -> Normalized {
    Normalized::new(value).expect("normalized")
}

/// The two ends over a table this side also moves, as the server does.
fn ends(params: Vec<(ParamId, Option<Error>)>) -> (Arc<SharedValues>, UnsentValues, TurnTable) {
    let turn_table = TurnTable::new(params.len());
    let (values, waiting) = channel(params, turn_table.clone());
    (values, waiting, turn_table)
}

fn sent(waiting: &mut UnsentValues) -> Vec<(ParamId, Normalized)> {
    waiting.collect_written();
    let count = waiting.sendable_count(8);
    let sent = waiting
        .first_unsent(count)
        .map(|(id, value, _)| (id, value));
    sent.collect()
}

/// A value of the plugin's user replaces one set before it that no request has carried: the block that follows sends
/// nothing, and the value is pending until the plugin has it.
#[test]
fn an_edit_replaces_a_value_not_yet_sent() {
    let id = ParamId::new(3);
    let (values, mut waiting, turn_table) = ends(vec![(id, None)]);
    values.store(id, value(0.75)).expect("a value");
    assert_eq!(sent(&mut waiting), [(id, value(0.75))]);
    // As the server does: the turn before the edit's replaces what was set, and the edit's is pending.
    let turn = values.draw();
    turn_table.advance(0, turn - STEP / 2);
    assert!(
        values
            .lock_table()
            .record_plugin_edit(id, value(0.25), turn)
    );
    assert_eq!(sent(&mut waiting), []);
    assert_eq!(values.lock_table().pending(), [(id, value(0.25))]);
    turn_table.advance(0, turn);
    assert_eq!(values.lock_table().pending(), []);
}

/// An edit older than a value set since is not to be told, and the value stays.
#[test]
fn an_edit_older_than_a_value_is_dropped() {
    let id = ParamId::new(1);
    let (values, mut waiting, _applied) = ends(vec![(id, None)]);
    let edited = values.draw();
    values.store(id, value(0.75)).expect("a value");
    assert!(
        !values
            .lock_table()
            .record_plugin_edit(id, value(0.25), edited)
    );
    assert_eq!(sent(&mut waiting), [(id, value(0.75))]);
}

/// A value the plugin has something newer than is neither pending nor sent.
#[test]
fn a_value_older_than_the_table_is_dropped() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting, turn_table) = ends(vec![(a, None), (b, None)]);
    values.store(a, value(0.25)).expect("a value");
    values.store(b, value(0.5)).expect("a value");
    turn_table.advance(0, values.draw());
    assert_eq!(sent(&mut waiting), [(b, value(0.5))]);
    assert_eq!(values.lock_table().pending(), [(b, value(0.5))]);
    turn_table.advance_all(values.draw());
    assert_eq!(sent(&mut waiting), []);
    assert_eq!(values.lock_table().pending(), []);
}

/// A value set while a restore is on its way is newer than the restored one, as it is in process, where a restore is
/// over before the next call. Another parameter gets the restored value, which no request carries.
#[test]
fn a_value_set_during_a_restore_stays() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting, turn_table) = ends(vec![(a, None), (b, None)]);
    let (restore, turn) = values.begin_restore(vec![(a, value(0.25)), (b, value(0.5))]);
    values.store(a, value(0.75)).expect("a value");
    turn_table.replace_all(turn);
    drop(values.lock_table().finish_restore(restore, Some(&[])));
    assert_eq!(sent(&mut waiting), [(a, value(0.75))]);
    assert_eq!(
        values.lock_table().pending(),
        [(a, value(0.75)), (b, value(0.5))]
    );
}

/// A value set while a restore is unanswered is not sent until the answer is dealt with.
#[test]
fn no_value_is_sent_while_a_restore_is_unanswered() {
    let id = ParamId::new(1);
    let (values, mut waiting, _applied) = ends(vec![(id, None)]);
    let (first, _) = values.begin_restore(Vec::new());
    let (second, _) = values.begin_restore(Vec::new());
    values.store(id, value(0.75)).expect("a value");
    assert_eq!(sent(&mut waiting), []);
    drop(values.lock_table().finish_restore(first, Some(&[])));
    assert_eq!(sent(&mut waiting), [], "the second is unanswered");
    let after = values.lock_table().finish_restore(second, None);
    assert_eq!(sent(&mut waiting), [], "its answer is not dealt with");
    drop(after);
    assert_eq!(sent(&mut waiting), [(id, value(0.75))]);
}

/// What was set before a restore is replaced by it if it succeeds, and stands if it fails.
#[test]
fn a_failed_restore_leaves_what_was_set_before_it() {
    let id = ParamId::new(1);
    for has_succeeded in [false, true] {
        let (values, mut waiting, turn_table) = ends(vec![(id, None)]);
        values.store(id, value(0.125)).expect("a value");
        let (restore, turn) = values.begin_restore(Vec::new());
        assert_eq!(values.lock_table().pending(), [], "replaced for now");
        if has_succeeded {
            turn_table.replace_all(turn);
        }
        drop(
            values
                .lock_table()
                .finish_restore(restore, has_succeeded.then_some(&[])),
        );
        let left: &[_] = match has_succeeded {
            true => &[],
            false => &[(id, value(0.125))],
        };
        assert_eq!(values.lock_table().pending(), left);
        assert_eq!(sent(&mut waiting), left);
    }
}

/// A save asked for while a restore is unanswered gets what the restore leaves if it succeeds, and the values from
/// before it if it fails: not one set after the save, nor one the plugin takes no value for.
#[test]
fn a_save_during_a_restore_has_the_values_it_leaves() {
    let (a, b, c) = (ParamId::new(1), ParamId::new(2), ParamId::new(3));
    let refused = ParamId::new(4);
    let why = Error::new(ErrorKind::Refused, "read-only");
    for (has_succeeded, expected) in [
        (true, [(a, value(0.25)), (b, value(0.75))].as_slice()),
        (false, &[(b, value(0.75)), (c, value(0.125))]),
    ] {
        let params = vec![
            (a, None),
            (b, None),
            (c, None),
            (refused, Some(why.clone())),
        ];
        let (values, _waiting, turn_table) = ends(params);
        values.store(c, value(0.125)).expect("a value");
        let of_state = [a, b, refused].map(|id| (id, value(0.25)));
        let (restore, turn) = values.begin_restore(of_state.to_vec());
        values.store(b, value(0.75)).expect("a value");
        assert_eq!(
            values.lock_table().pending(),
            [(a, value(0.25)), (b, value(0.75))]
        );
        let save = values.lock_table().snapshot();
        // Newer than the save.
        values.store(a, value(1.0)).expect("a value");
        if has_succeeded {
            turn_table.replace_all(turn);
        }
        drop(
            values
                .lock_table()
                .finish_restore(restore, has_succeeded.then_some(&[])),
        );
        let table = values.lock_table();
        // The server read its table before it read the state.
        let saved = table.pending_of_snapshot(&save, |slot| table.table_turn(slot));
        assert_eq!(saved, expected, "succeeded: {has_succeeded}");
    }
}

/// The counter is in memory the server writes: a turn far from the last one drawn here is not taken.
#[test]
fn a_turn_far_from_the_last_is_not_believed() {
    let cells: Arc<Box<[Cell]>> = Arc::new(Box::new([Cell::new(0), Cell::new(0)]));
    let shared = TurnTable::over(Arc::clone(&cells) as Arc<dyn Cells>);
    let (values, _waiting) = channel(vec![(ParamId::new(1), None)], shared);
    let first = values.draw();
    cells[0].store(u64::MAX / 2, Ordering::Relaxed);
    assert_eq!(values.draw(), first + STEP);
}

/// Sets, blocks that take some of what waits, and changes the plugin made, in any order: what is pending is what was
/// set and neither taken nor changed since.
#[test]
fn what_is_pending_is_what_was_neither_taken_nor_replaced() {
    let ids: Vec<ParamId> = (1..=4).map(ParamId::new).collect();
    for seed in 1..=2_000_u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let params = ids.iter().map(|&id| (id, None)).collect();
        let (values, mut waiting, turn_table) = ends(params);
        let mut expected = std::collections::BTreeMap::new();
        for step in 0..60 {
            let slot = below(ids.len());
            match below(4) {
                0 | 1 => {
                    let new = value(below(64) as f64 / 64.0);
                    values.store(ids[slot], new).expect("a value");
                    expected.insert(ids[slot], new);
                }
                2 => {
                    turn_table.advance(slot, values.draw());
                    expected.remove(&ids[slot]);
                }
                _ => {
                    waiting.collect_written();
                    let count = waiting.sendable_count(1 + below(2));
                    let taken: Vec<_> = waiting.first_unsent(count).collect();
                    for (id, sent, turn) in taken {
                        let slot = ids.iter().position(|&at| at == id).expect("listed");
                        turn_table.advance(slot, turn);
                        assert_eq!(expected.remove(&id), Some(sent), "seed {seed}, step {step}");
                    }
                    waiting.mark_sent(count);
                }
            }
            let pending: Vec<_> = expected.iter().map(|(&id, &value)| (id, value)).collect();
            assert_eq!(
                values.lock_table().pending(),
                pending,
                "seed {seed}, step {step}"
            );
        }
    }
}

/// A block that carries a pushed change is newer than an edit the server heard before it, which
/// is then not told; one heard after it is.
#[test]
fn an_edit_heard_before_a_push_is_not_told() {
    let id = ParamId::new(1);
    let value = Normalized::new(0.5).expect("in range");
    let (values, mut waiting) = channel(vec![(id, None)], TurnTable::new(1));
    let heard = values.draw();
    waiting.mark_pushed(id, value, values.draw());
    assert!(!values.record_plugin_edit(id, value, heard));
    assert!(values.record_plugin_edit(id, value, values.draw()));
}

/// A pushed value is pending, and in the snapshot of a save, until the plugin has it. One of a
/// block that did not run is not.
#[test]
fn a_pushed_value_is_pending_until_the_plugin_has_it() {
    let id = ParamId::new(1);
    let (values, mut waiting, turn_table) = ends(vec![(id, None)]);
    let turn = values.draw();
    waiting.mark_pushed(id, value(0.5), turn);
    assert_eq!(values.lock_table().pending(), [(id, value(0.5))]);
    let before = values.lock_table().snapshot();
    assert_eq!(
        values.lock_table().pending_of_snapshot(&before, |_| 0),
        [(id, value(0.5))]
    );
    turn_table.advance(0, turn);
    assert_eq!(values.lock_table().pending(), []);

    let failed = values.draw();
    waiting.mark_pushed(id, value(0.25), failed);
    waiting.take_back_pushed(failed);
    assert_eq!(values.lock_table().pending(), []);
}

/// Of the values a deactivation tells the server for a format whose `set` tells it, only those a
/// block was sent with are listed: the server may not have run the block, and has the others.
#[test]
fn only_a_pushed_value_is_told_with_the_end_of_a_vst3_activation() {
    let (set, pushed) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting, turn_table) = ends(vec![(set, None), (pushed, None)]);
    values.store(set, value(0.25)).expect("a value");
    let turn = values.draw();
    waiting.mark_pushed(pushed, value(0.5), turn);
    assert_eq!(
        values.lock_table().pushed_with_turns(),
        [(pushed, value(0.5), turn)]
    );
    // One the plugin has since is not told.
    turn_table.advance(1, turn);
    assert_eq!(values.lock_table().pushed_with_turns(), []);
}
