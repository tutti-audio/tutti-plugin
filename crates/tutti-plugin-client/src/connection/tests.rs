use std::sync::mpsc::{self, Receiver};

use tutti_plugin_types::{MenuAction, StatePurpose};
use tutti_plugin_wire::Request;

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

/// The limits read the numbers as the order on the wire. A request that sends what waits ahead of itself is numbered
/// after what it sends.
#[test]
fn a_call_is_numbered_in_the_order_it_is_queued() {
    let (mut state, queued) = state(PLUGIN);
    let a = ParamId::new(1);
    state.set_values(PLUGIN, 1, &[(a, value(0.1))]);
    state.set_values(PLUGIN, 2, &[(a, value(0.2))]);
    let save = Ask::Save(StatePurpose::Project);
    let saving = state.start_call(
        PLUGIN,
        (save.name(), CallKind::from(&save)),
        Unnumbered::new(PLUGIN, &save).expect("encoded"),
        Vec::new(),
        Box::new(|_| {}),
    );
    assert!(saving.is_ok());
    let numbers: Vec<u64> = queued
        .try_iter()
        .map(|OutgoingMessage(message, _)| {
            wire::decode::<Request<'_>>(&message)
                .expect("a request")
                .call
        })
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    // The first is answered. The values that went ahead of the save are a quick call, whose limit the save does not
    // hide.
    state.calls.remove(&1);
    let soon = Instant::now() + Duration::from_secs(31);
    assert!(state.has_overdue_call(soon));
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
            values.begin_restore(Vec::new());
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

/// An edit is newer than a value that waits, unless that was set after a restore that has no answer yet: the edit was
/// made before the restore, so the controller is still to be given the value, as the processor is.
#[test]
fn an_edit_older_than_a_restore_leaves_the_value_that_waits() {
    for format in [tutti_plugin_db::Format::Vst3, tutti_plugin_db::Format::Au] {
        for restoring in [false, true] {
            let (mut state, queued) = state(PLUGIN);
            let (a, b) = (ParamId::new(1), ParamId::new(2));
            let (values, waiting) = crate::values::channel(vec![(a, None), (b, None)]);
            if restoring {
                values.begin_restore(Vec::new());
            }
            let entry = state.plugins.get_mut(&PLUGIN).expect("added");
            entry.tracker = Some(NoticeTracker {
                format,
                gestures: Arc::new(crate::gestures::Gestures::new(waiting.ids())),
                values: Arc::clone(&values),
            });
            state.set_values(PLUGIN, 1, &[(b, value(0.1))]);
            values.lock_table().store(a, value(0.2)).expect("a value");
            state.set_values(PLUGIN, 2, &[(a, value(0.2))]);
            let entry = state.plugins.get_mut(&PLUGIN).expect("added");
            entry.handle_notice(&Notice::Edit {
                id: a,
                kind: EditKind::Value(value(0.9)),
            });
            state.finish_value_call(PLUGIN, 1);
            let kept = match restoring {
                true => vec![(a, 0.2)],
                false => Vec::new(),
            };
            assert_eq!(
                sent(&queued),
                [(1, 1, vec![(b, 0.1)]), (2, 2, kept)],
                "{format}, restoring: {restoring}"
            );
        }
    }
}

/// State with the calls of `asks` unanswered, numbered in that order, all made at `made`.
fn calling(made: Instant, asks: &[Ask<'static>]) -> State {
    let (mut state, _queued) = state(PLUGIN);
    for ask in asks {
        let request = Unnumbered::new(PLUGIN, ask).expect("encoded");
        let call = state.enqueue(request, Vec::new()).expect("a queue");
        let pending_call = PendingCall {
            name: ask.name(),
            kind: CallKind::from(ask),
            notify: None,
            answer: Box::new(|_| {}),
            values_plugin: None,
            limit_counts_from: made,
        };
        state.calls.insert(call, pending_call);
    }
    state
}

fn menu_item() -> Ask<'static> {
    Ask::RunMenuItem(MenuAction::new(1, None, 1, true))
}

/// Whether the calls of `asks` are past a limit `seconds` after they were made, with the limits a
/// server has unless the app says otherwise.
fn is_overdue_after(seconds: u64, asks: &[Ask<'static>]) -> bool {
    let made = Instant::now();
    calling(made, asks).has_overdue_call(made + Duration::from_secs(seconds))
}

/// A day, far past every limit.
const DAY: u64 = 24 * 60 * 60;

#[test]
fn a_menu_item_has_no_limit() {
    assert!(!is_overdue_after(DAY, &[menu_item()]));
}

#[test]
fn what_is_made_after_a_menu_item_is_not_counted_while_it_is_unanswered() {
    for behind in [Ask::Ports, Ask::Close, Ask::Deactivate] {
        let name = behind.name();
        assert!(!is_overdue_after(DAY, &[menu_item(), behind]), "{name}");
    }
}

/// A deactivation is answered when the server's main thread comes to it, which a menu item made
/// after it may keep it from.
#[test]
fn a_deactivation_made_before_a_menu_item_is_not_counted_while_it_is_unanswered() {
    assert!(!is_overdue_after(DAY, &[Ask::Deactivate, menu_item()]));
}

#[test]
fn what_is_made_before_a_menu_item_keeps_its_limit() {
    assert!(!is_overdue_after(29, &[Ask::Ports, menu_item()]));
    assert!(is_overdue_after(30, &[Ask::Ports, menu_item()]));
    assert!(!is_overdue_after(299, &[Ask::Close, menu_item()]));
    assert!(is_overdue_after(300, &[Ask::Close, menu_item()]));
}

/// Every call the server may leave until no plugin code is on the stack has the long limit, but
/// for a menu item, which has none.
#[test]
fn what_ends_an_editor_an_activation_or_a_plugin_has_the_long_limit() {
    let asks = [Ask::CloseEditor, Ask::Close, Ask::Abandon, Ask::Deactivate];
    for ask in asks {
        let name = format!("{ask:?}");
        assert!(!is_overdue_after(299, std::slice::from_ref(&ask)), "{name}");
        assert!(is_overdue_after(300, &[ask]), "{name}");
    }
}
