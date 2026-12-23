use super::*;

/// A value of the plugin's user replaces one set before it that no request has carried: the block that follows sends
/// nothing, and the value is pending until the server says the plugin has taken everything.
#[test]
fn an_edit_replaces_a_value_not_yet_sent() {
    let id = ParamId::new(3);
    let (values, mut waiting) = channel(vec![(id, None)]);
    let edited = Normalized::new(0.25).expect("normalized");
    let set = Normalized::new(0.75).expect("normalized");
    values.set().store(id, set).expect("a value");
    waiting.sweep();
    assert_eq!(waiting.sendable(8), 1);
    values.set().edited(id, edited);
    waiting.sweep();
    assert_eq!(waiting.sendable(8), 0);
    assert_eq!(values.set().pending(), [(id, edited)]);
    let generation = waiting.sent(0).expect("nothing left to send");
    waiting.applied(generation);
    assert_eq!(values.set().pending(), []);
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
    values.begin_restore();
    values.set().store(a, value(0.75)).expect("a value");
    let after = values
        .set()
        .answer_restore(Some(vec![(a, value(0.25)), (b, value(0.5))]));
    values.end_restore();
    assert_eq!(after.set, [(b, value(0.5))]);
    assert_eq!(values.set().pending(), [(a, value(0.75)), (b, value(0.5))]);
}

/// Of two restores on their way, the values of the first are gone when the second succeeds.
#[test]
fn a_later_restore_replaces_the_values_of_an_earlier_one() {
    let id = ParamId::new(1);
    let (values, _waiting) = channel(vec![(id, None)]);
    values.begin_restore();
    values.begin_restore();
    values.set().answer_restore(Some(vec![(id, value(0.25))]));
    values.end_restore();
    assert_eq!(values.set().pending(), []);
    values.set().answer_restore(Some(Vec::new()));
    values.end_restore();
    assert_eq!(values.set().pending(), []);
}

/// Of two restores on their way, the values of the first stand when the second fails, less one set between them.
#[test]
fn a_failed_restore_leaves_the_values_of_the_one_before() {
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    let (values, _waiting) = channel(vec![(a, None), (b, None)]);
    values.begin_restore();
    values.set().store(a, value(0.75)).expect("a value");
    values.begin_restore();
    values
        .set()
        .answer_restore(Some(vec![(a, value(0.25)), (b, value(0.5))]));
    values.end_restore();
    values.set().answer_restore(None);
    values.end_restore();
    assert_eq!(values.set().pending(), [(a, value(0.75)), (b, value(0.5))]);
}
