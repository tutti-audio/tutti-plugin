//! What a plugin tells its host, and the wake.

use std::sync::mpsc;
use std::time::Instant;

use tutti_plugin_client::Notice;
use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::tutti_plugin_types::{EditKind, RestartReasons};
use tutti_plugin_client::tutti_units::Normalized;
use tutti_plugin_db::Format;
use tutti_shared_plugin::transcript::Kind;

use crate::script::{saved, telling};
use crate::support::*;

/// The test plugin's triggers: parameter values changed, a changed state, and a main-thread call that changes it.
const RESTART: u8 = 1;
const LATENCY: u8 = 2;
const VALUES_CHANGED: u8 = 8;
const TEXT_CHANGED: u8 = 9;
/// A gesture on `Gain` with the values 0.25 and 0.5 (VST 3).
const EDIT_GESTURE: u8 = 24;
const DIRTY: u8 = 13;
const CALLBACK: u8 = 15;
/// A main-thread call that asks for another, each time.
const CALLBACK_AGAIN: u8 = 16;

/// What a call raised is there when its reply is, once however often it was raised between two takes, and in the order
/// of a take in process, however the server's takes brought it.
#[test]
fn what_a_call_raised_is_there_with_its_reply() {
    let (rig, server) = (Rig::new(), server());
    for format in FORMATS {
        let mut plugin = load(&server, &rig.shared(format));
        let _ = plugin.take_notices();
        get(plugin.restore(&telling(DIRTY)));
        get(plugin.restore(&telling(DIRTY)));
        assert_eq!(plugin.take_notices(), [Notice::StateDirty], "{format}");
        assert_eq!(plugin.take_notices(), [], "{format}");

        // What two calls said of one notice is one notice saying both.
        get(plugin.restore(&telling(VALUES_CHANGED)));
        get(plugin.restore(&telling(TEXT_CHANGED)));
        get(plugin.restore(&telling(LATENCY)));
        get(plugin.restore(&telling(RESTART)));
        assert_eq!(
            plugin.take_notices(),
            [
                Notice::Restart(RestartReasons::LATENCY),
                Notice::ParamsChanged {
                    values: true,
                    info: true
                }
            ],
            "{format}"
        );
    }
}

/// What the plugin's user did is there in the order made, each time.
#[test]
fn edits_cross_in_the_order_made() {
    let (rig, server) = (Rig::new(), server());
    let mut plugin = load(&server, &rig.shared(Format::Vst3));
    let _ = plugin.take_notices();
    get(plugin.restore(&telling(EDIT_GESTURE)));
    get(plugin.restore(&telling(EDIT_GESTURE)));
    let edit = |kind| Notice::Edit {
        id: ParamId::new(0),
        kind,
    };
    // A take keeps the last value of a gesture, as in process; the gestures of two calls are both there.
    let gesture = [
        edit(EditKind::Begin),
        edit(EditKind::Value(Normalized::new(0.5).unwrap())),
        edit(EditKind::End),
    ];
    assert_eq!(plugin.take_notices(), [gesture.clone(), gesture].concat());
}

/// The server takes as an app does, which is when a CLAP plugin gets the main-thread call it asked for.
#[test]
fn a_plugin_gets_the_main_thread_call_it_asked_for() {
    let (rig, server) = (Rig::new(), server());
    let mut plugin = load(&server, &rig.shared(Format::Clap));
    get(plugin.restore(&telling(CALLBACK)));
    assert_eq!(plugin.take_notices(), [Notice::StateDirty]);
}

/// A main-thread call asked for from inside one is made with no request of the client's: the server takes once after
/// each request, so more calls than requests are the server's own.
#[test]
fn a_plugin_that_asks_again_inside_its_main_thread_call_gets_another() {
    let (rig, server) = (Rig::new(), server());
    let mut plugin = load(&server, &rig.shared(Format::Clap));
    get(plugin.restore(&telling(CALLBACK_AGAIN)));
    let hung = Instant::now() + LIMIT;
    for requests in 1.. {
        if saved(&mut plugin).of(Kind::MainThread).count() > requests {
            break;
        }
        assert!(Instant::now() < hung, "no call but those of the requests");
    }
}

/// Two plugins of one server each have their own notices, state and wake.
#[test]
fn each_plugin_of_a_server_has_its_own_notices_and_wake() {
    let (rig, server) = (Rig::new(), server());
    let [mut quiet, mut told] = FORMATS.map(|format| {
        let (woke, wakes) = mpsc::channel();
        let file = rig.shared(format);
        let host = host().with_wake(move || {
            let _ = woke.send(());
        });
        let plugin = get(server.load(&file.path, &file.id, host));
        // The load's answer woke.
        wakes.recv_timeout(LIMIT).expect("the wake of the load");
        assert!(wakes.try_recv().is_err());
        (plugin, wakes)
    });
    get(told.0.restore(&telling(DIRTY)));
    // The notice's wake and then the answer's.
    for _ in 0..2 {
        told.1.recv_timeout(LIMIT).expect("a wake");
    }
    assert_eq!(told.0.take_notices(), [Notice::StateDirty]);
    assert_eq!(quiet.0.take_notices(), []);
    assert!(quiet.1.try_recv().is_err(), "a wake of the other plugin");
}
