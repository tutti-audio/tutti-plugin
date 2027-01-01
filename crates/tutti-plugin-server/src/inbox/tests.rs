use std::sync::mpsc;

use tutti_plugin_types::InstanceId;
use tutti_plugin_wire as wire;

use super::*;

fn request(call: u64, ask: Ask<'_>) -> Event {
    let request = Request {
        call,
        plugin: InstanceId(1),
        ask,
    };
    let bytes = wire::encode("test", &request).expect("a request");
    Event::Message(bytes, Vec::new())
}

/// The call of what `drain_kind` is given next; 0 for the end.
fn next(inbox: &mut Inbox, drain_kind: DrainKind) -> Option<u64> {
    Some(match inbox.next(drain_kind)? {
        Event::Message(message, _) => {
            wire::decode::<Request<'_>>(&message)
                .expect("a request")
                .call
        }
        Event::End => 0,
    })
}

/// A turn takes what ends nothing, leaves the first that ends something and all after it, and the pass takes them in
/// the order they came.
#[test]
fn a_turn_leaves_what_ends_something_and_what_follows_it() {
    let ending = [
        || Ask::Close,
        || Ask::CloseEditor,
        || Ask::Abandon,
        || Ask::Deactivate {
            pending: Vec::new(),
        },
        || Ask::RunMenuItem(tutti_plugin_types::MenuAction::new(1, None, 1, true)),
        // Any ARA request, whatever it says.
        || {
            Ask::Ara(tutti_plugin_wire::ara::Ask::Factory {
                factory: InstanceId(1),
            })
        },
    ];
    for ask in ending {
        let (queue, events) = mpsc::channel();
        let mut inbox = Inbox::new(events);
        for event in [
            request(1, Ask::Params),
            request(2, ask()),
            request(3, Ask::Params),
        ] {
            let _ = queue.send(event);
        }
        assert_eq!(next(&mut inbox, DrainKind::RunLoopTurn), Some(1));
        assert_eq!(next(&mut inbox, DrainKind::RunLoopTurn), None);
        assert_eq!(next(&mut inbox, DrainKind::RunLoopTurn), None);
        assert_eq!(next(&mut inbox, DrainKind::FullPass), Some(2));
        assert_eq!(next(&mut inbox, DrainKind::RunLoopTurn), Some(3));
        assert_eq!(next(&mut inbox, DrainKind::FullPass), None);
    }
}

#[test]
fn a_turn_leaves_the_clients_end() {
    let (queue, events) = mpsc::channel();
    let mut inbox = Inbox::new(events);
    let _ = queue.send(Event::End);
    assert_eq!(next(&mut inbox, DrainKind::RunLoopTurn), None);
    assert_eq!(next(&mut inbox, DrainKind::FullPass), Some(0));
    drop(queue);
    assert_eq!(next(&mut inbox, DrainKind::RunLoopTurn), None);
    assert_eq!(next(&mut inbox, DrainKind::FullPass), Some(0));
}
