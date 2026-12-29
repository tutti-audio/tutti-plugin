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
    let (values, _waiting) = channel(vec![(a, None), (b, None)]);
    values.begin_restore(vec![(a, value(0.25)), (b, value(0.5))]);
    values.lock_table().store(a, value(0.75)).expect("a value");
    let after = values.lock_table().finish_restore(true);
    assert_eq!(after.set_values, [(b, value(0.5))]);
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
    values.begin_restore(Vec::new());
    values.begin_restore(Vec::new());
    values.lock_table().store(id, value(0.75)).expect("a value");
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0);
    drop(values.lock_table().finish_restore(true));
    waiting.collect_written();
    assert_eq!(waiting.sendable_count(8), 0, "the second is unanswered");
    let after = values.lock_table().finish_restore(false);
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
    values.begin_restore(vec![(id, value(0.25))]);
    values.begin_restore(Vec::new());
    values.lock_table().finish_restore(true);
    assert_eq!(values.lock_table().pending(), []);
    values.lock_table().finish_restore(true);
    assert_eq!(values.lock_table().pending(), []);
}

/// Of two restores on their way, the values of the first stand when the second fails, less one set between them.
#[test]
fn a_failed_restore_leaves_the_values_of_the_one_before() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, _waiting) = channel(vec![(a, None), (b, None)]);
    values.begin_restore(vec![(a, value(0.25)), (b, value(0.5))]);
    values.lock_table().store(a, value(0.75)).expect("a value");
    values.begin_restore(Vec::new());
    values.lock_table().finish_restore(true);
    values.lock_table().finish_restore(false);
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
        values.begin_restore(of_state.to_vec());
        values.lock_table().store(b, value(0.75)).expect("a value");
        assert_eq!(
            values.lock_table().pending(),
            [(a, value(0.25)), (b, value(0.75))]
        );
        let at_save = values.lock_table().pending_at_save();
        // Newer than the save.
        values.lock_table().store(a, value(1.0)).expect("a value");
        values.lock_table().finish_restore(has_succeeded);
        let mut saved = Vec::new();
        at_save.merge_into(&mut saved);
        assert_eq!(saved, expected, "succeeded: {has_succeeded}");
    }
}
