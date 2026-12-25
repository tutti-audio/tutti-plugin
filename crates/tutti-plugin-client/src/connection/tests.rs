use std::sync::mpsc::{self, Receiver};

use super::*;

/// What a state queues for the writer thread.
type Queued = Receiver<(Vec<u8>, Vec<OwnedHandle>)>;

/// A state with one plugin, and what it queues for the writer.
fn state(plugin: InstanceId) -> (State, Queued) {
    let (queue, queued) = mpsc::channel();
    let mut state = State {
        queue: Some(queue),
        ..State::default()
    };
    let added = Plugin {
        notify: None,
        sink: None,
        notices: Notices::default(),
        counts: ControllerCounts::default(),
        tracker: None,
        editor_open: false,
        sets: BTreeMap::new(),
    };
    state.plugins.insert(plugin, added);
    (state, queued)
}

/// The values queued since the last look, each with its call.
fn sent(queued: &Queued) -> Vec<(u64, ParamId, f64)> {
    queued
        .try_iter()
        .map(|(message, _)| {
            let request: Request<'_> = wire::decode(&message).expect("a request");
            let Ask::Tell { id, value } = request.ask else {
                panic!("not a value")
            };
            (request.call, id, value.get())
        })
        .collect()
}

fn value(of: f64) -> Normalized {
    Normalized::new(of).expect("in range")
}

const PLUGIN: InstanceId = InstanceId(1);

#[test]
fn one_value_of_a_parameter_is_on_its_way_and_the_latest_follows_its_answer() {
    let (mut state, queued) = state(PLUGIN);
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    for step in 1..=100 {
        state.set_value(PLUGIN, a, value(f64::from(step) / 100.0));
    }
    state.set_value(PLUGIN, b, value(0.5));
    let first = sent(&queued);
    assert_eq!(first, [(1, a, 0.01), (2, b, 0.5)]);
    assert_eq!(state.calls.len(), 2, "one call waits for each parameter");

    state.calls.remove(&1);
    state.value_answered(PLUGIN, a, 1);
    assert_eq!(sent(&queued), [(3, a, 1.0)]);
    state.calls.remove(&3);
    state.value_answered(PLUGIN, a, 3);
    assert_eq!(sent(&queued), [], "nothing is left to send");
    state.set_value(PLUGIN, a, value(0.25));
    assert_eq!(sent(&queued), [(4, a, 0.25)]);
}

#[test]
fn what_waits_goes_ahead_of_another_request_and_an_older_answer_sends_nothing() {
    let (mut state, queued) = state(PLUGIN);
    let a = ParamId::new(1);
    state.set_value(PLUGIN, a, value(0.1));
    state.set_value(PLUGIN, a, value(0.2));
    state.send_waiting(PLUGIN);
    assert_eq!(sent(&queued), [(1, a, 0.1), (2, a, 0.2)]);
    state.set_value(PLUGIN, a, value(0.3));
    state.value_answered(PLUGIN, a, 1);
    assert_eq!(sent(&queued), [], "the second is still on its way");
    state.value_answered(PLUGIN, a, 2);
    assert_eq!(sent(&queued), [(3, a, 0.3)]);
}

#[test]
fn an_edit_of_the_plugins_user_replaces_the_value_that_waits() {
    let (mut state, queued) = state(PLUGIN);
    let a = ParamId::new(1);
    state.set_value(PLUGIN, a, value(0.1));
    state.set_value(PLUGIN, a, value(0.2));
    let kind = EditKind::Value(value(0.9));
    state.notices(PLUGIN, vec![Notice::Edit { id: a, kind }]);
    state.value_answered(PLUGIN, a, 1);
    assert_eq!(sent(&queued), [(1, a, 0.1)]);
}

/// A change of all the plugin's values is newer than a value that waits, unless that was set after a restore that has
/// no answer yet.
#[test]
fn a_units_values_change_replaces_the_values_that_wait() {
    for restoring in [false, true] {
        let (mut state, queued) = state(PLUGIN);
        let a = ParamId::new(1);
        let (values, waiting) = crate::values::channel(vec![(a, None)]);
        if restoring {
            values.begin_restore();
        }
        state.plugins.get_mut(&PLUGIN).expect("added").tracker = Some(NoticeTracker {
            format: tutti_plugin_db::Format::Au,
            gestures: Arc::new(crate::gestures::Gestures::new(waiting.ids())),
            values,
        });
        state.set_value(PLUGIN, a, value(0.1));
        state.set_value(PLUGIN, a, value(0.2));
        let changed = Notice::ParamsChanged {
            values: true,
            info: false,
        };
        state.notices(PLUGIN, vec![changed]);
        state.value_answered(PLUGIN, a, 1);
        let expected: &[_] = match restoring {
            true => &[(1, a, 0.1), (2, a, 0.2)],
            false => &[(1, a, 0.1)],
        };
        assert_eq!(sent(&queued), expected, "restoring: {restoring}");
    }
}
