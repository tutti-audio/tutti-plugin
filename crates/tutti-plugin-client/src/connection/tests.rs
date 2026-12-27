use std::sync::mpsc::{self, Receiver};

use super::*;

fn state(plugin: InstanceId) -> (State, Receiver<OutgoingMessage>) {
    let (queue, queued) = mpsc::channel();
    let mut state = State::new(queue);
    let added = Plugin {
        notify: None,
        ara_sink: None,
        reports: Arc::new(ReportQueue::default()),
        counts: ControllerCounts::default(),
        tracker: None,
        is_editor_open: false,
        value_sends: ValueSends::default(),
    };
    state.plugins.insert(plugin, added);
    (state, queued)
}

/// A call, its mark and its values.
type Sent = (u64, u64, Vec<(ParamId, f64)>);

fn sent(queued: &Receiver<OutgoingMessage>) -> Vec<Sent> {
    queued
        .try_iter()
        .map(|outgoing| {
            let OutgoingMessage(message, _) = outgoing;
            let request: Request<'_> = wire::decode(&message).expect("a request");
            let Ask::SetValues { mark, values } = request.ask else {
                panic!("not values")
            };
            let values = values.iter().map(|&(id, v)| (id, v.get())).collect();
            (request.call, mark, values)
        })
        .collect()
}

fn value(of: f64) -> Normalized {
    Normalized::new(of).expect("in range")
}

const PLUGIN: InstanceId = InstanceId(1);

#[test]
fn one_message_is_on_its_way_and_what_is_set_meanwhile_follows_its_answer() {
    let (mut state, queued) = state(PLUGIN);
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    for step in 1..=100_u32 {
        state.set_values(PLUGIN, step.into(), &[(a, value(f64::from(step) / 100.0))]);
    }
    state.set_values(PLUGIN, 101, &[(b, value(0.5))]);
    assert_eq!(sent(&queued), [(1, 1, vec![(a, 0.01)])]);
    assert_eq!(state.calls.len(), 1);

    state.calls.remove(&1);
    state.finish_value_call(PLUGIN, 1);
    assert_eq!(sent(&queued), [(2, 101, vec![(a, 1.0), (b, 0.5)])]);
    state.calls.remove(&2);
    state.finish_value_call(PLUGIN, 2);
    assert_eq!(sent(&queued), [], "nothing is left to send");
    state.set_values(PLUGIN, 102, &[(a, value(0.25))]);
    assert_eq!(sent(&queued), [(3, 102, vec![(a, 0.25)])]);
}

#[test]
fn what_waits_goes_ahead_of_another_request_and_an_older_answer_sends_nothing() {
    let (mut state, queued) = state(PLUGIN);
    let a = ParamId::new(1);
    state.set_values(PLUGIN, 1, &[(a, value(0.1))]);
    state.set_values(PLUGIN, 2, &[(a, value(0.2))]);
    state.send_unsent_values(PLUGIN);
    assert_eq!(
        sent(&queued),
        [(1, 1, vec![(a, 0.1)]), (2, 2, vec![(a, 0.2)])]
    );
    state.set_values(PLUGIN, 3, &[(a, value(0.3))]);
    state.finish_value_call(PLUGIN, 1);
    assert_eq!(sent(&queued), [], "the second is still on its way");
    state.finish_value_call(PLUGIN, 2);
    assert_eq!(sent(&queued), [(3, 3, vec![(a, 0.3)])]);
}

/// An edit of a parameter whose value is not on its way is newer than the value that waits, which
/// is not sent over it. Its mark still is.
#[test]
fn an_edit_of_the_plugins_drops_the_value_that_waits() {
    let (mut state, queued) = state(PLUGIN);
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    state.set_values(PLUGIN, 1, &[(b, value(0.1))]);
    state.set_values(PLUGIN, 2, &[(a, value(0.2))]);
    let entry = state.plugins.get_mut(&PLUGIN).expect("added");
    entry.handle_notice(&Notice::Edit {
        id: a,
        kind: EditKind::Value(value(0.9)),
    });
    state.finish_value_call(PLUGIN, 1);
    assert_eq!(sent(&queued), [(1, 1, vec![(b, 0.1)]), (2, 2, Vec::new())]);
}

/// An edit that arrives while a value of its parameter is on its way was made before the controller
/// had that value, and so before one that waits too: both stand.
#[test]
fn an_edit_older_than_a_value_on_its_way_keeps_what_waits() {
    let (mut state, queued) = state(PLUGIN);
    let a = ParamId::new(1);
    state.set_values(PLUGIN, 1, &[(a, value(0.1))]);
    state.set_values(PLUGIN, 2, &[(a, value(0.2))]);
    let entry = state.plugins.get_mut(&PLUGIN).expect("added");
    entry.handle_notice(&Notice::Edit {
        id: a,
        kind: EditKind::Value(value(0.9)),
    });
    state.finish_value_call(PLUGIN, 1);
    assert_eq!(
        sent(&queued),
        [(1, 1, vec![(a, 0.1)]), (2, 2, vec![(a, 0.2)])]
    );
}

/// A change of all the plugin's values is newer than a value that waits, unless that was set after a
/// restore that has no answer yet.
#[test]
fn a_units_values_change_replaces_the_values_that_wait() {
    for restoring in [false, true] {
        let (mut state, queued) = state(PLUGIN);
        let a = ParamId::new(1);
        let (values, waiting) = crate::values::channel(vec![(a, None)]);
        if restoring {
            values.begin_restore();
        }
        let entry = state.plugins.get_mut(&PLUGIN).expect("added");
        entry.tracker = Some(NoticeTracker {
            format: tutti_plugin_db::Format::Au,
            gestures: Arc::new(crate::gestures::Gestures::new(waiting.ids())),
            values,
        });
        state.set_values(PLUGIN, 1, &[(a, value(0.1))]);
        state.set_values(PLUGIN, 2, &[(a, value(0.2))]);
        let entry = state.plugins.get_mut(&PLUGIN).expect("added");
        entry.handle_notice(&Notice::ParamsChanged {
            values: true,
            info: false,
        });
        state.finish_value_call(PLUGIN, 1);
        let kept = match restoring {
            true => vec![(a, 0.2)],
            false => Vec::new(),
        };
        assert_eq!(
            sent(&queued),
            [(1, 1, vec![(a, 0.1)]), (2, 2, kept)],
            "restoring: {restoring}"
        );
    }
}
