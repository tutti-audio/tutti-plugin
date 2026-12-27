//! What a plugin tells its host, and the wake.

use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use tutti_plugin_client::tutti_buffers::MaxBlock;
use tutti_plugin_client::tutti_events::Timed;
use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::tutti_plugin_types::{
    Capacity, EditKind, Host, Layout, ParamChange, RestartReasons, Setup,
};
use tutti_plugin_client::tutti_units::{Normalized, SampleRate, Samples};
use tutti_plugin_client::{
    Controller, Notice, Output, Process, Processor, Reports, Server, StatePurpose,
};
use tutti_plugin_db::Format;
use tutti_shared_plugin::transcript::Kind;

use crate::script::{saved, telling};
use crate::support::*;

/// The test plugin's triggers: parameter values changed, a changed state, and a main-thread call that changes it.
const RESTART: u8 = 1;
/// A main-thread call from a thread of the plugin's own, which is refused and counted.
const MISUSE: u8 = 19;
/// The `Script` parameter's id.
const SCRIPT: u32 = 4;
const BLOCK: usize = 64;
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
/// first said, however the server's takes brought it.
#[test]
fn what_a_call_raised_is_there_with_its_reply() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(format), &host());
        let _ = taken(&mut reports);
        get(plugin.restore(&telling(DIRTY), StatePurpose::Project));
        get(plugin.restore(&telling(DIRTY), StatePurpose::Project));
        assert_eq!(taken(&mut reports), [Notice::StateDirty], "{format}");
        assert_eq!(taken(&mut reports), [], "{format}");

        // What two calls said of one notice is one notice saying both.
        get(plugin.restore(&telling(VALUES_CHANGED), StatePurpose::Project));
        get(plugin.restore(&telling(TEXT_CHANGED), StatePurpose::Project));
        get(plugin.restore(&telling(LATENCY), StatePurpose::Project));
        get(plugin.restore(&telling(RESTART), StatePurpose::Project));
        assert_eq!(
            taken(&mut reports),
            [
                Notice::ParamsChanged {
                    values: true,
                    info: true
                },
                Notice::Restart(RestartReasons::LATENCY),
            ],
            "{format}"
        );
    }
}

/// What the plugin's user did is there in the order made, each time.
#[test]
fn edits_cross_in_the_order_made() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(Format::Vst3), &host());
    let _ = taken(&mut reports);
    get(plugin.restore(&telling(EDIT_GESTURE), StatePurpose::Project));
    get(plugin.restore(&telling(EDIT_GESTURE), StatePurpose::Project));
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
    assert_eq!(taken(&mut reports), [gesture.clone(), gesture].concat());
}

/// The server takes as an app does, which is when a CLAP plugin gets the main-thread call it asked for.
#[test]
fn a_plugin_gets_the_main_thread_call_it_asked_for() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(Format::Clap), &host());
    get(plugin.restore(&telling(CALLBACK), StatePurpose::Project));
    assert_eq!(taken(&mut reports), [Notice::StateDirty]);
}

/// A main-thread call asked for from inside one is made with no request of the client's: the server takes once after
/// each request, so more calls than requests are the server's own.
#[test]
fn a_plugin_that_asks_again_inside_its_main_thread_call_gets_another() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut plugin = load(&server, &plugin_files.shared(Format::Clap));
    get(plugin.restore(&telling(CALLBACK_AGAIN), StatePurpose::Project));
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
    let (plugin_files, server) = (PluginFiles::new(), server());
    let [mut quiet, mut told] = FORMATS.map(|format| {
        let (woke, wakes) = mpsc::channel();
        let file = plugin_files.shared(format);
        let host = host().with_notify(move || {
            let _ = woke.send(());
        });
        let plugin = get(server.load(file.source(), &host));
        // The load's answer woke.
        wakes.recv_timeout(LIMIT).expect("the wake of the load");
        assert!(wakes.try_recv().is_err());
        (plugin, wakes)
    });
    get(told.0.0.restore(&telling(DIRTY), StatePurpose::Project));
    // The notice's wake and then the answer's.
    for _ in 0..2 {
        told.1.recv_timeout(LIMIT).expect("a wake");
    }
    assert_eq!(taken(&mut told.0.1), [Notice::StateDirty]);
    assert_eq!(taken(&mut quiet.0.1), []);
    assert!(quiet.1.try_recv().is_err(), "a wake of the other plugin");
}

/// Makes the CLAP test plugin tell `trigger` from a block: the value of its `Script` parameter, pushed for it.
fn told_in_a_block(processor: &mut Processor<f32>, trigger: u8) {
    let change = ParamChange {
        id: ParamId::new(SCRIPT),
        value: Normalized::new(f64::from(trigger) / 255.0).expect("a value"),
    };
    processor
        .push_param(Timed::new(Samples::ZERO, change))
        .expect("room");
    let mut out = Output::new(&Capacity::default());
    let block = Process::new(Samples::new(BLOCK));
    processor.send(block).expect("sent");
    processor
        .recv_deadline(Instant::now() + LIMIT, &mut [], &mut out)
        .expect("a reply");
}

/// What a block brought is there with no call of the app's, after its wake: an edit the plugin wrote in the block, and
/// what the plugin asked of its host from it, a main-thread call included.
#[test]
fn what_a_block_brought_is_told_with_no_call() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let told: [(u8, Notice); 3] = [
        (
            EDIT_GESTURE,
            Notice::Edit {
                id: ParamId::new(0),
                kind: EditKind::Begin,
            },
        ),
        (RESTART, Notice::Restart(RestartReasons::empty())),
        (CALLBACK, Notice::StateDirty),
    ];
    // Installed once: a library copied over while the server has it open would be another one under its feet.
    let file = plugin_files.shared(Format::Clap);
    for (trigger, expected) in told {
        let (woke, wakes) = mpsc::channel();
        let host = host().with_notify(move || {
            let _ = woke.send(());
        });
        let (_controller, mut processor, mut reports) = active(&server, &file, &host);
        let _ = taken(&mut reports);
        while wakes.try_recv().is_ok() {}
        told_in_a_block(&mut processor, trigger);
        let mut notices = Vec::new();
        while !notices.contains(&expected) {
            wakes
                .recv_timeout(LIMIT)
                .unwrap_or_else(|_| panic!("trigger {trigger}: {notices:?}"));
            notices.extend(taken(&mut reports));
        }
    }
}

/// A call the plugin makes wrongly raises nothing: the count is there all the same, with no call of the app's, when the
/// blocks have stopped.
#[test]
fn a_count_a_block_left_is_told_with_no_call() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, _reports) =
        active(&server, &plugin_files.shared(Format::Clap), &host());
    told_in_a_block(&mut processor, MISUSE);
    let hung = Instant::now() + LIMIT;
    while controller.counts().wrong_thread_calls == 0 {
        assert!(Instant::now() < hung, "the count was not told");
        thread::yield_now();
    }
    assert_eq!(controller.counts().wrong_thread_calls, 1);
}

/// An active CLAP test plugin with no audio ports.
fn active(server: &Server, file: &File, host: &Host) -> (Controller, Processor<f32>, Reports) {
    let (mut plugin, reports) = reported(server, file, host);
    let ports = get(plugin.ports());
    // No port is active, so a block needs no audio.
    let off = |count: usize| vec![None; count];
    let layout = Layout::new(
        &ports,
        off(ports.audio_inputs.len()),
        off(ports.audio_outputs.len()),
    )
    .expect("an entry for each port");
    let setup = Setup::new(
        SampleRate::new(48_000.0).expect("a rate"),
        MaxBlock::new(Samples::new(BLOCK)).expect("a block size"),
        layout,
    );
    let (controller, processor) = get(plugin.activate::<f32>(setup));
    (controller, processor, reports)
}
