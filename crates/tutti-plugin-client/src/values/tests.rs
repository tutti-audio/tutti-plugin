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
