use super::*;

/// A value of the plugin's user replaces one set before it that no request has carried: the block that follows sends
/// nothing, and the value is pending until the server says the plugin has taken everything.
#[test]
fn an_edit_replaces_a_value_not_yet_sent() {
    let id = ParamId::new(3);
    let (values, mut waiting) = channel(vec![(id, None)]);
    let edited = Normalized::new(0.25).expect("normalized");
    let set = Normalized::new(0.75).expect("normalized");
    values.lock_table().store(id, set).expect("a value");
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 1);
    values.lock_table().record_plugin_edit(id, edited);
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0);
    assert_eq!(values.lock_table().pending(), [(id, edited)]);
    let generation = waiting.mark_sent(0).expect("nothing left to send");
    waiting.set_applied(generation);
    assert_eq!(values.lock_table().pending(), []);
}

fn value(value: f64) -> Normalized {
    Normalized::new(value).expect("normalized")
}

/// A value set while a restore is on its way is newer than the restored one, as it is in process, where a restore is
/// over before the next call. Another parameter gets the restored value.
#[test]
fn a_value_set_during_a_restore_stays() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting) = channel(vec![(a, None), (b, None)]);
    let restore = values.begin_restore(vec![(a, value(0.25)), (b, value(0.5))]);
    values.lock_table().store(a, value(0.75)).expect("a value");
    drop(values.lock_table().finish_restore(restore, Some(&[])));
    waiting.collect_written();
    let sent: Vec<_> = waiting.first_unsent(8).collect();
    assert_eq!(sent, [(a, value(0.75))]);
    assert_eq!(
        values.lock_table().pending(),
        [(a, value(0.75)), (b, value(0.5))]
    );
}

/// A value set while a restore is unanswered is not sent until the answer is dealt with.
#[test]
fn no_value_is_sent_while_a_restore_is_unanswered() {
    let id = ParamId::new(1);
    let (values, mut waiting) = channel(vec![(id, None)]);
    let first = values.begin_restore(Vec::new());
    let second = values.begin_restore(Vec::new());
    values.lock_table().store(id, value(0.75)).expect("a value");
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0);
    drop(values.lock_table().finish_restore(first, Some(&[])));
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0, "the second is unanswered");
    let after = values.lock_table().finish_restore(second, None);
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0, "its answer is not dealt with");
    drop(after);
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 1);
    assert_eq!(waiting.restore_count(), 2);
}

/// Of two restores on their way, the values of the first are gone when the second succeeds.
#[test]
fn a_later_restore_replaces_the_values_of_an_earlier_one() {
    let id = ParamId::new(1);
    let (values, _waiting) = channel(vec![(id, None)]);
    let first = values.begin_restore(vec![(id, value(0.25))]);
    let second = values.begin_restore(Vec::new());
    values.lock_table().finish_restore(first, Some(&[]));
    assert_eq!(values.lock_table().pending(), []);
    values.lock_table().finish_restore(second, Some(&[]));
    assert_eq!(values.lock_table().pending(), []);
}

/// Of two restores on their way, the values of the first stand when the second fails, less one set between them.
#[test]
fn a_failed_restore_leaves_the_values_of_the_one_before() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, _waiting) = channel(vec![(a, None), (b, None)]);
    let first = values.begin_restore(vec![(a, value(0.25)), (b, value(0.5))]);
    values.lock_table().store(a, value(0.75)).expect("a value");
    let second = values.begin_restore(Vec::new());
    values.lock_table().finish_restore(first, Some(&[]));
    values.lock_table().finish_restore(second, None);
    assert_eq!(
        values.lock_table().pending(),
        [(a, value(0.75)), (b, value(0.5))]
    );
}

/// An Audio Unit has its own edit: a value set before it is neither sent nor pending, and another parameter's stays.
#[test]
fn a_units_edit_drops_the_value_set_before_it() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting) = channel(vec![(a, None), (b, None)]);
    values.lock_table().store(a, value(0.25)).expect("a value");
    values.lock_table().store(b, value(0.5)).expect("a value");
    values.lock_table().drop_unsent_value(a);
    waiting.collect_written();
    assert_eq!(
        waiting.first_unsent(8).collect::<Vec<_>>(),
        [(b, value(0.5))]
    );
    assert_eq!(values.lock_table().pending(), [(b, value(0.5))]);
}

/// While a restore is unanswered its values are pending, the newer ones set since in place of theirs, and none that
/// the plugin takes no value for. A save asked for then gets the same if the restore succeeds, and the values from
/// before it if it fails.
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
        let (values, _waiting) = channel(params);
        values.lock_table().store(c, value(0.125)).expect("a value");
        let of_state = [a, b, refused].map(|id| (id, value(0.25)));
        let restore = values.begin_restore(of_state.to_vec());
        values.lock_table().store(b, value(0.75)).expect("a value");
        assert_eq!(
            values.lock_table().pending(),
            [(a, value(0.25)), (b, value(0.75))]
        );
        let save = values.lock_table().begin_save();
        // Newer than the save.
        values.lock_table().store(a, value(1.0)).expect("a value");
        values
            .lock_table()
            .finish_restore(restore, has_succeeded.then_some(&[]));
        let saved = values.lock_table().finish_save(save);
        assert_eq!(saved, expected, "succeeded: {has_succeeded}");
    }
}

/// The user turns a knob in the plugin's window, which the server tells before it answers the restores asked for: the
/// edit is older than each of them, and stands if they fail. A save asked for after them has the same.
#[test]
fn an_edit_is_older_than_an_unanswered_restore() {
    for (first_succeeds, second_succeeds, expected) in [
        (true, true, 0.5),
        (false, true, 0.5),
        (true, false, 0.25),
        (false, false, 0.875),
    ] {
        let id = ParamId::new(1);
        let (values, _waiting) = channel(vec![(id, None)]);
        values
            .lock_table()
            .store(id, value(0.125))
            .expect("a value");
        let first = values.begin_restore(vec![(id, value(0.25))]);
        let second = values.begin_restore(vec![(id, value(0.5))]);
        let save = values.lock_table().begin_save();
        assert!(!values.lock_table().record_plugin_edit(id, value(0.875)));
        assert_eq!(values.lock_table().pending(), [(id, value(0.5))]);
        drop(
            values
                .lock_table()
                .finish_restore(first, first_succeeds.then_some(&[])),
        );
        drop(
            values
                .lock_table()
                .finish_restore(second, second_succeeds.then_some(&[])),
        );
        let expected = [(id, value(expected))];
        assert_eq!(values.lock_table().pending(), expected);
        assert_eq!(values.lock_table().finish_save(save), expected);
    }
}

/// An edit told before the answer to a save was made before it: the save has it, though the plugin has it when the
/// answer comes, and a value set after the save is newer.
#[test]
fn a_save_has_an_edit_made_before_it() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting) = channel(vec![(a, None), (b, None)]);
    values.lock_table().store(a, value(0.25)).expect("a value");
    let save = values.lock_table().begin_save();
    values.lock_table().store(b, value(0.5)).expect("a value");
    assert!(values.lock_table().record_plugin_edit(a, value(0.75)));
    assert!(!values.lock_table().record_plugin_edit(b, value(0.75)));
    let pending = [(a, value(0.75)), (b, value(0.5))];
    assert_eq!(values.lock_table().pending(), pending);
    waiting.collect_written();
    let sent: Vec<_> = waiting.first_unsent(8).collect();
    assert_eq!(sent, [(b, value(0.5))]);
    let applied = waiting.mark_sent(1).expect("nothing left to send");
    waiting.set_applied(applied);
    assert_eq!(values.lock_table().pending(), []);
    let saved = values.lock_table().finish_save(save);
    assert_eq!(saved, [(a, value(0.75)), (b, value(0.75))]);
}

/// An edit made while the plugin loads a state is newer than the state, and older than the values that came with it. The
/// processor has both from the server, so no
/// request carries either.
#[test]
fn an_edit_during_the_load_of_a_state_stays() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting) = channel(vec![(a, None), (b, None)]);
    let restore = values.begin_restore(vec![(b, value(0.25))]);
    let edits = [(a, value(0.75)), (b, value(0.75))];
    for (id, value) in edits {
        values.lock_table().record_plugin_edit(id, value);
    }
    drop(values.lock_table().finish_restore(restore, Some(&edits)));
    let pending = [(a, value(0.75)), (b, value(0.25))];
    assert_eq!(values.lock_table().pending(), pending);
    waiting.collect_written();
    let sent: Vec<_> = waiting.first_unsent(8).collect();
    assert_eq!(sent, []);
}

/// A value read before an edit is stale after it, also when the edit is older than an unanswered restore.
#[test]
fn an_edit_makes_a_value_taken_before_it_stale() {
    for is_restoring in [false, true] {
        let id = ParamId::new(1);
        let (values, _waiting) = channel(vec![(id, None)]);
        values.lock_table().store(id, value(0.5)).expect("a value");
        let taken = values.lock_table().pending_with_replacement_counts();
        let [(_, _, times)] = taken[..] else {
            panic!("one value: {taken:?}");
        };
        if is_restoring {
            values.begin_restore(Vec::new());
        }
        assert!(!values.lock_table().is_replaced_since(id, times));
        values.lock_table().record_plugin_edit(id, value(0.75));
        assert!(values.lock_table().is_replaced_since(id, times));
    }
}

/// A value taken to be put over what a read answers is stale once the plugin has changed its values, also when a
/// restore was asked for in between. One that came with that restore, or was set after it, is not.
#[test]
fn a_change_of_values_makes_those_set_before_it_stale() {
    let id = ParamId::new(1);
    for is_restoring in [false, true] {
        let (values, _waiting) = channel(vec![(id, None)]);
        values
            .lock_table()
            .store(id, value(0.875))
            .expect("a value");
        let [(_, _, times)] = values.lock_table().pending_with_replacement_counts()[..] else {
            panic!("one value is pending");
        };
        if is_restoring {
            values.begin_restore(Vec::new());
        }
        values.lock_table().drop_all_unsent();
        assert!(values.lock_table().is_replaced_since(id, times));
    }
    for is_set_after in [false, true] {
        let (values, _waiting) = channel(vec![(id, None)]);
        let restored = (!is_set_after).then_some((id, value(0.875)));
        values.begin_restore(restored.into_iter().collect());
        if is_set_after {
            values
                .lock_table()
                .store(id, value(0.875))
                .expect("a value");
        }
        let [(_, _, times)] = values.lock_table().pending_with_replacement_counts()[..] else {
            panic!("one value is pending");
        };
        values.lock_table().drop_all_unsent();
        assert!(!values.lock_table().is_replaced_since(id, times));
    }
}

/// A restore that cannot be sent fails at once, before the ones the server has: it alone is over.
#[test]
fn a_restore_that_is_not_sent_leaves_the_one_before_unanswered() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, mut waiting) = channel(vec![(a, None), (b, None)]);
    let sent = values.begin_restore(vec![(a, value(0.25))]);
    values.lock_table().store(b, value(0.5)).expect("a value");
    let not_sent = values.begin_restore(vec![(a, value(0.75))]);
    drop(values.lock_table().finish_restore(not_sent, None));
    let both = [(a, value(0.25)), (b, value(0.5))];
    assert_eq!(values.lock_table().pending(), both);
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0, "the first is unanswered");
    drop(values.lock_table().finish_restore(sent, Some(&[])));
    assert_eq!(values.lock_table().pending(), both);
}

/// One thing that happened, in the order the plugin's main thread comes to it.
#[derive(Clone, Debug)]
enum Event {
    Value {
        id: ParamId,
        /// `None`: the plugin has one of its own.
        value: Option<Normalized>,
        /// The step at which the plugin had taken it.
        taken_at: Option<usize>,
    },
    Restore {
        number: RequestNumber,
        brought: Vec<(ParamId, Normalized)>,
        /// The edits made since the plugin began to load the state.
        edits: Option<Vec<(ParamId, Normalized)>>,
        state: RestoreState,
    },
    Save {
        number: RequestNumber,
        asked_at: usize,
        is_answered: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RestoreState {
    Unanswered,
    Succeeded,
    Failed,
}

impl Event {
    fn new(id: ParamId, value: Option<Normalized>) -> Event {
        Event::Value {
            id,
            value,
            taken_at: None,
        }
    }

    fn is_unanswered(&self) -> bool {
        match self {
            Event::Value { .. } => false,
            Event::Restore { state, .. } => *state == RestoreState::Unanswered,
            Event::Save { is_answered, .. } => !is_answered,
        }
    }
}

/// The values the plugin had not taken before `step`, by going through `events` in order.
fn replay(events: &[Event], step: usize) -> Vec<(ParamId, Normalized)> {
    let mut values = std::collections::BTreeMap::new();
    for event in events {
        match event {
            Event::Value {
                id,
                value,
                taken_at,
            } => {
                let is_taken = taken_at.is_some_and(|at| at < step);
                values.insert(*id, value.filter(|_| !is_taken));
            }
            Event::Restore { brought, state, .. } if *state != RestoreState::Failed => {
                values.clear();
                values.extend(brought.iter().map(|&(id, value)| (id, Some(value))));
            }
            Event::Restore { .. } | Event::Save { .. } => {}
        }
    }
    values
        .into_iter()
        .filter_map(|(id, value)| Some((id, value?)))
        .collect()
}

/// Random sets, edits in the plugin as each format tells them, restores that succeed, fail or cannot be sent, saves,
/// blocks and late answers, against a log of the same steps that is gone through from its start each time. At the end
/// what is unanswered fails in any order, as when the server ends.
#[test]
fn the_values_are_those_of_the_same_steps_in_order() {
    const STEPS: usize = 40;
    let ids: Vec<ParamId> = (1..=5).map(ParamId::new).collect();
    let writable = &ids[..3];
    let mut deepest = 0;
    for seed in 1..=10_000_u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let why = Error::new(ErrorKind::Refused, "read-only");
        let mut params: Vec<_> = writable.iter().map(|id| (*id, None)).collect();
        params.push((ids[3], Some(why)));
        let (values, mut waiting) = channel(params);
        let mut log: Vec<Event> = Vec::new();
        for step in 0..STEPS + 20 {
            let why = format!("seed {seed}, step {step}");
            let unanswered: Vec<usize> = (0..log.len())
                .filter(|&at| log[at].is_unanswered())
                .collect();
            let is_restoring = unanswered
                .iter()
                .any(|&at| matches!(log[at], Event::Restore { .. }));
            deepest = deepest.max(unanswered.len());
            let id = writable[below(3)];
            let new = value(below(64) as f64 / 64.0);
            let mut answer = None;
            match below(11) {
                _ if step >= STEPS => {
                    if !unanswered.is_empty() {
                        answer = Some((unanswered[below(unanswered.len())], false));
                    }
                }
                0 | 1 => {
                    values.lock_table().store(id, new).expect("a value");
                    log.push(Event::new(id, Some(new)));
                }
                2 => {
                    // The plugin edits a read-only parameter too.
                    let id = ids[below(4)];
                    values.lock_table().record_plugin_edit(id, new);
                    // The server tells it before the answer to what is unanswered.
                    let at = unanswered.first().copied().unwrap_or(log.len());
                    // A restore that is the oldest may have begun, and then has until its answer.
                    if let Some(Event::Restore { edits, .. }) = log.get_mut(at) {
                        if edits.is_none() && below(2) == 0 {
                            *edits = Some(Vec::new());
                        }
                        if let Some(edits) = edits {
                            edits.retain(|(other, _)| *other != id);
                            edits.push((id, new));
                        }
                    }
                    log.insert(at, Event::new(id, Some(new)));
                }
                3 => {
                    let restored: Vec<_> = (0..below(4))
                        .map(|_| (ids[below(5)], value(below(64) as f64 / 64.0)))
                        .collect();
                    let number = values.begin_restore(restored.clone());
                    let mut brought = restored;
                    brought.retain(|(id, _)| writable.contains(id));
                    log.push(Event::Restore {
                        number,
                        brought,
                        edits: None,
                        state: RestoreState::Unanswered,
                    });
                    if below(4) == 0 {
                        answer = Some((log.len() - 1, false));
                    }
                }
                4 => {
                    let number = values.lock_table().begin_save();
                    log.push(Event::Save {
                        number,
                        asked_at: step,
                        is_answered: false,
                    });
                }
                // New values of a CLAP plugin's, and one of an Audio Unit's.
                kind @ (5 | 6) => {
                    let changed = match kind {
                        5 => ids[..4].to_vec(),
                        _ => vec![id],
                    };
                    let is_newest = match kind {
                        5 => values.lock_table().drop_all_unsent(),
                        _ => values.lock_table().drop_unsent_value(id),
                    };
                    assert_eq!(is_newest, !is_restoring, "{why}");
                    // The plugin had them before what is unanswered. What was set since counts as
                    // older than they are, but not what comes after a restore.
                    let first = unanswered.first().copied().unwrap_or(log.len());
                    let restore = unanswered
                        .iter()
                        .find(|&&at| matches!(log[at], Event::Restore { .. }));
                    let end = restore.copied().unwrap_or(log.len());
                    let (older, kept): (Vec<_>, Vec<_>) = log.drain(first..end).partition(
                        |event| matches!(event, Event::Value { id, .. } if changed.contains(id)),
                    );
                    let changed = changed.iter().map(|&id| Event::new(id, None));
                    let now: Vec<_> = older.into_iter().chain(changed).chain(kept).collect();
                    log.splice(first..first, now);
                }
                7 | 8 => {
                    if let Some(&oldest) = unanswered.first() {
                        answer = Some((oldest, below(3) > 0));
                    }
                }
                _ => {
                    // A block with room for one or two values, which the plugin takes at once.
                    waiting.collect_written();
                    let count = waiting.sendable_count(1 + below(2));
                    let now = replay(&log, step);
                    for sent in waiting.first_unsent(count) {
                        assert!(!is_restoring, "{why}: sent too soon");
                        assert!(now.contains(&sent), "{why}: {sent:?} of {now:?}");
                    }
                    if let Some(applied) = waiting.mark_sent(count) {
                        waiting.set_applied(applied);
                        for event in &mut log {
                            if let Event::Value { taken_at, .. } = event
                                && !is_restoring
                            {
                                taken_at.get_or_insert(step);
                            }
                        }
                    }
                }
            }
            if let Some((at, has_succeeded)) = answer {
                let before = log[..at].to_vec();
                match &mut log[at] {
                    Event::Restore {
                        number,
                        brought,
                        edits,
                        state,
                    } => {
                        let edits = edits.take().unwrap_or_default();
                        let answer = has_succeeded.then_some(&edits[..]);
                        drop(values.lock_table().finish_restore(*number, answer));
                        *state = match has_succeeded {
                            true => RestoreState::Succeeded,
                            false => RestoreState::Failed,
                        };
                        // The values are set now, which the plugin can take, over the edits made while it loaded the
                        // state. Of two for one parameter the last counts.
                        let set: Vec<_> = (edits.iter().chain(brought.iter()))
                            .filter(|_| has_succeeded)
                            .map(|&(id, value)| Event::new(id, Some(value)))
                            .collect();
                        log.splice(at + 1..at + 1, set);
                    }
                    Event::Save {
                        number,
                        asked_at,
                        is_answered,
                    } => {
                        let saved = values.lock_table().finish_save(*number);
                        assert_eq!(saved, replay(&before, *asked_at), "{why}");
                        *is_answered = true;
                    }
                    Event::Value { .. } => panic!("a value is no request"),
                }
            }
            let pending = values.lock_table().pending();
            assert_eq!(pending, replay(&log, usize::MAX), "{why}");
        }
    }
    assert!(deepest > 4, "{deepest} requests unanswered at once");
}
