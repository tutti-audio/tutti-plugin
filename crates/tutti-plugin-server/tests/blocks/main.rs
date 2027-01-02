//! What a processor of a plugin in a server does when the server is late, hangs, crashes or is gone, over the fault
//! plugin (`tutti-fault-plugin`), whose `process` waits for a file or faults, and over the host's test plugin.
//!
//! Every send and receive runs on a thread inside a `RealtimeScope` and the allocation check, as an app's audio
//! callback does. A deadline that has passed is the test's way to miss: no test waits for time to pass.

// What the other test binaries use more of.
#[allow(dead_code)]
#[path = "../process/fault.rs"]
mod fault;
#[allow(dead_code)]
#[path = "../support/mod.rs"]
mod support;

#[cfg(target_os = "linux")]
mod priority;
mod restores;
#[cfg(target_os = "macos")]
mod workgroup;

use std::thread;
use std::time::{Duration, Instant};

use assert_no_alloc::assert_no_alloc;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_client::tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::tutti_events::Timed;
use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::tutti_plugin_types::{Event, Layout, Notice, OutEvent, State};
use tutti_plugin_client::tutti_units::{Losses, Normalized, Samples};
use tutti_plugin_client::{
    Controller, ErrorKind, ExitCause, Output, Process, Processor, Reports, Server, StatePurpose,
    Timeouts,
};
use tutti_plugin_db::Format;
use tutti_plugin_types::ProcessError;
use tutti_shared_plugin::transcript::{self, Saved};

use crate::support::*;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const FRAMES: usize = 64;

/// Runs `callback` as an audio callback runs: on a thread of its own, where an allocation aborts the test and a lock
/// panics it.
fn audio_thread<T: Send>(callback: impl FnOnce() -> T + Send) -> T {
    thread::scope(|scope| {
        scope
            .spawn(|| {
                assert_no_alloc(|| {
                    let _realtime = tutti_rt_scope::RealtimeScope::enter();
                    callback()
                })
            })
            .join()
            .expect("the callback does not panic")
    })
}

/// A deadline only a hang runs out.
fn far() -> Instant {
    Instant::now() + LIMIT
}

/// One block of the fault plugin, which has no input and one mono output: into `audio`.
fn send(processor: &mut Processor<f32>) -> Result<(), ProcessError> {
    processor.send(Process::new(Samples::new(FRAMES)))
}

fn receive(
    processor: &mut Processor<f32>,
    deadline: Instant,
    audio: &mut [f32; FRAMES],
    out: &mut Output,
) -> Result<(), ProcessError> {
    let mut outputs = [PlanesMut::new(audio, ChannelCount::MONO).expect("planes")];
    processor
        .recv_deadline(deadline, &mut outputs, out)
        .map(drop)
}

/// The fault plugin in `mode`, active.
fn faulty(
    server: &Server,
    plugin_files: &PluginFiles,
    name: &str,
    mode: &str,
) -> (Controller, Processor<f32>) {
    let file = plugin_files.fault(Format::Clap, name, mode);
    let mut plugin = load(server, &file);
    let setup = crate::fault::setup_of(&mut plugin);
    get(plugin.activate::<f32>(setup))
}

/// A plugin whose blocks wait until the returned file is made.
fn waiting(
    server: &Server,
    plugin_files: &PluginFiles,
    name: &str,
) -> (Controller, Processor<f32>, Release) {
    let release = plugin_files.path(&format!("release-{name}"));
    let mode = format!("wait-in-process({})", release.display());
    let (controller, processor) = faulty(server, plugin_files, name, &mode);
    (controller, processor, Release(release))
}

struct Release(std::path::PathBuf);

impl Release {
    fn now(&self) {
        std::fs::write(&self.0, b"").expect("the file");
    }

    /// Until the plugin of [`waiting`] is in a block.
    fn wait_until_entered(&self) {
        let start = Instant::now();
        while !self.0.with_extension("entered").exists() {
            assert!(start.elapsed() < LIMIT, "no block came");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Whether the plugin of [`waiting`] has been destroyed.
    fn is_destroyed(&self) -> bool {
        self.0.with_extension("destroyed").exists()
    }

    fn wait_until_destroyed(&self) {
        let start = Instant::now();
        while !self.is_destroyed() {
            assert!(start.elapsed() < LIMIT, "the plugin is kept");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn notes(out: &Output) -> Vec<usize> {
    out.events()
        .filter(|e| matches!(e.value, OutEvent::NoteOn { .. }))
        .map(|e| e.offset.get())
        .collect()
}

/// Sends and receives until the server has answered what was missed: each send takes the late answer if it is there.
fn send_once_free(processor: &mut Processor<f32>) {
    let start = Instant::now();
    loop {
        match audio_thread(|| send(processor)) {
            Ok(()) => return,
            Err(error) => assert_eq!(error.kind(), ErrorKind::Busy, "{error}"),
        }
        assert!(start.elapsed() < LIMIT, "the late answer did not come");
        thread::yield_now();
    }
}

#[test]
fn a_miss_is_timed_out_and_what_it_wrote_comes_with_the_next_block() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, release) = waiting(&server, &plugin_files, "miss");
    let mut out = Output::new(&Default::default());
    let mut audio = [0.5; FRAMES];
    audio_thread(|| {
        send(&mut processor).expect("sent");
        let error = receive(&mut processor, Instant::now(), &mut audio, &mut out)
            .expect_err("the plugin waits");
        assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
        // The plugin still runs the block.
        let error = send(&mut processor).expect_err("an answer is owed");
        assert_eq!(error.kind(), ErrorKind::Busy, "{error}");
        let error = receive(&mut processor, far(), &mut audio, &mut out).expect_err("given up");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    });
    assert_eq!(audio, [0.5; FRAMES], "a miss writes no audio");
    assert_eq!(processor.counts().blocks_lost.late, 1);
    assert_eq!(processor.counts().blocks_lost.refused, 1, "the busy send");

    release.now();
    send_once_free(&mut processor);
    audio_thread(|| receive(&mut processor, far(), &mut audio, &mut out)).expect("a block");
    // The late block's note, then this block's.
    assert_eq!(notes(&out), [0, 0]);
    assert_eq!(audio, [1.0; FRAMES]);
    drop(controller);
}

#[test]
fn what_was_pushed_for_a_busy_send_is_dropped_and_counted() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor) = shared(&server, &plugin_files, Format::Vst3);
    let change = tutti_plugin_client::tutti_plugin_types::ParamChange {
        id: ParamId::new(GAIN),
        value: Normalized::new(0.5).expect("in range"),
    };
    audio_thread(|| {
        let input = [0.0_f32; FRAMES * 2];
        let inputs = [Planes::new(&input, ChannelCount::STEREO).expect("planes")];
        processor
            .send(Process::new(Samples::new(FRAMES)).audio_in(&inputs))
            .expect("sent");
        processor
            .push_param(Timed::new(Samples::ZERO, change))
            .expect("room");
        let event = Event::Midi {
            port: 0,
            channel: 0,
            message: Message::ControlChange {
                controller: ControllerNumber::new(1).expect("a controller"),
                value: U7::MAX,
            },
        };
        processor
            .push_event(Timed::new(Samples::ZERO, event))
            .expect("room");
        // Its answer is not received, so the next one is refused.
        let error = send(&mut processor).expect_err("not received");
        assert_eq!(error.kind(), ErrorKind::Busy, "{error}");
    });
    assert_eq!(processor.counts().input_params_lost, Losses::refused(1));
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    drop(controller);
}

#[test]
fn a_crash_in_process_is_gone() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut controller, mut processor) =
        faulty(&server, &plugin_files, "crash", "segfault-in-process");
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    let error = audio_thread(|| {
        send(&mut processor).expect("sent");
        receive(&mut processor, far(), &mut audio, &mut out).expect_err("the server dies")
    });
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    let error = audio_thread(|| send(&mut processor)).expect_err("gone");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    assert!(server.exit_status().is_some());
    let error = answer(controller.save(StatePurpose::Project)).expect_err("gone");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}

/// The wait's deadline is a day: only the server's end can end it in the test's time.
#[test]
fn a_kill_ends_a_wait_on_a_hung_plugin_at_once() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, _never) = waiting(&server, &plugin_files, "hang");
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    let day = Instant::now() + std::time::Duration::from_secs(86_400);
    audio_thread(|| send(&mut processor)).expect("sent");
    let start = Instant::now();
    let error = thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            audio_thread(|| receive(&mut processor, day, &mut audio, &mut out))
                .expect_err("the server is killed")
        });
        server.kill();
        waiting.join().expect("no panic")
    });
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    assert!(start.elapsed() < LIMIT);
    drop(controller);
}

#[test]
fn a_hung_plugin_keeps_no_other_plugin_of_the_server_from_its_blocks() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (hung, mut stuck, release) = waiting(&server, &plugin_files, "stuck");
    let (other, mut running, free) = waiting(&server, &plugin_files, "running");
    free.now();
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    audio_thread(|| {
        send(&mut stuck).expect("sent");
        for _ in 0..3 {
            send(&mut running).expect("sent");
            receive(&mut running, far(), &mut audio, &mut out).expect("a block");
        }
    });
    // The main thread of the server answers too.
    get(load(&server, &plugin_files.shared(Format::Clap)).ports());
    release.now();
    drop((hung, other));
}

#[test]
fn two_plugins_are_sent_to_and_then_received_from() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (first, mut a, release_a) = waiting(&server, &plugin_files, "first");
    let (second, mut b, release_b) = waiting(&server, &plugin_files, "second");
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    audio_thread(|| {
        send(&mut a).expect("sent");
        send(&mut b).expect("sent while the first is out");
    });
    // The second finishes first: they run at the same time, and neither waits for the other.
    release_b.now();
    audio_thread(|| receive(&mut b, far(), &mut audio, &mut out)).expect("the second");
    release_a.now();
    audio_thread(|| receive(&mut a, far(), &mut audio, &mut out)).expect("the first");
    drop((first, second));
}

#[test]
fn a_dropped_controller_leaves_the_processor_gone_and_a_dropped_processor_does_not_stop_the_controller()
 {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, release) = waiting(&server, &plugin_files, "controller");
    release.now();
    drop(controller);
    let error = audio_thread(|| send(&mut processor)).expect_err("ended");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");

    let mut plugin = load(&server, &plugin_files.shared(Format::Clap));
    let setup = crate::fault::setup_of(&mut plugin);
    let (mut controller, processor) = get(plugin.activate::<f32>(setup));
    drop(processor);
    // The plugin stays active and answers.
    get(controller.save(StatePurpose::Project));
}

#[test]
fn a_dropped_controller_ends_the_plugin_while_its_processor_is_kept() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, processor, release) = waiting(&server, &plugin_files, "idle");
    release.now();
    drop(controller);
    release.wait_until_destroyed();
    drop(processor);
}

#[test]
fn a_block_that_runs_when_its_controller_is_dropped_is_answered() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, release) = waiting(&server, &plugin_files, "abandon");
    audio_thread(|| send(&mut processor)).expect("sent");
    release.wait_until_entered();
    drop(controller);
    // The server answers in order, so it has taken the drop once this is loaded.
    drop(load(&server, &plugin_files.shared(Format::Clap)));
    assert!(!release.is_destroyed(), "the block still runs");

    release.now();
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    audio_thread(|| receive(&mut processor, far(), &mut audio, &mut out)).expect("the block");
    assert_eq!(audio, [1.0; FRAMES]);
    release.wait_until_destroyed();
}

#[test]
fn deactivation_waits_for_the_block_that_runs() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, release) = waiting(&server, &plugin_files, "deactivate");
    audio_thread(|| send(&mut processor)).expect("sent");
    let mut deactivated = controller.deactivate(processor);
    // The server's main thread is free while its audio thread is in the plugin.
    let other = plugin_files.shared(Format::Clap);
    drop(load(&server, &other));
    assert!(deactivated.try_wait().is_err(), "the block still runs");
    release.now();
    let deactivated = get(deactivated);
    let mut plugin = deactivated.plugin;
    let setup = crate::fault::setup_of(&mut plugin);
    let (again, processor) = get(plugin.activate::<f32>(setup));
    get(again.close(processor));
}

/// The server answers other calls while it waits to deactivate, and each would otherwise start
/// the deactivation's limit again.
#[test]
fn a_stuck_deactivation_passes_its_limit_while_other_calls_are_answered() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut other = load(&server, &plugin_files.shared(Format::Clap));
    let (controller, mut processor, _release) = waiting(&server, &plugin_files, "deactivate");
    audio_thread(|| send(&mut processor)).expect("sent");
    server.set_timeouts(Timeouts::new().with_load(Duration::from_millis(500)));
    let _deactivated = controller.deactivate(processor);
    let mut ended = server.ended();
    let start = Instant::now();
    let exit = loop {
        if let Ok(exit) = ended.try_wait() {
            break exit;
        }
        assert!(start.elapsed() < LIMIT, "never past its limit");
        let _ = answer(other.ports());
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(exit.cause(), ExitCause::TimedOut);
}

#[test]
fn an_activation_too_large_for_the_exchange_is_unsupported() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut plugin = load(&server, &plugin_files.shared(Format::Clap));
    let mut setup = crate::fault::setup_of(&mut plugin);
    setup.max_block = MaxBlock::new(Samples::new(1 << 22)).expect("a block");
    let failed = answer(plugin.activate::<f32>(setup.clone())).expect_err("too large");
    let (plugin, error) = failed.into_parts();
    let plugin = plugin.expect("the server is there");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    // The plugin came back as it was.
    setup.max_block = MaxBlock::new(Samples::new(FRAMES)).expect("a block");
    let (controller, processor) = get(plugin.activate::<f32>(setup));
    get(controller.close(processor));
}

#[test]
fn a_value_set_between_a_send_and_its_receive_is_pending_until_a_later_block_has_it() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let file = plugin_files.shared(Format::Clap);
    let mut plugin = load(&server, &file);
    let setup = crate::fault::setup_of(&mut plugin);
    let ports = get(plugin.ports());
    let id = get(plugin.params())
        .into_iter()
        .filter_map(Result::ok)
        .find(|p| {
            !p.flags()
                .contains(tutti_plugin_client::tutti_plugin_types::ParamFlags::READ_ONLY)
        })
        .expect("a writable parameter")
        .id();
    let (mut controller, mut processor) = get(plugin.activate::<f32>(setup));
    let half = Normalized::new(0.5).expect("in range");
    let mut out = Output::new(&Default::default());
    let inputs: Vec<Vec<f32>> = ports
        .audio_inputs
        .iter()
        .map(|p| vec![0.0; p.channels.channels().count() * FRAMES])
        .collect();
    let views: Vec<Planes<'_, f32>> = inputs
        .iter()
        .zip(&ports.audio_inputs)
        .map(|(data, p)| Planes::new(data, p.channels.channels()).expect("planes"))
        .collect();
    let mut outputs: Vec<Vec<f32>> = ports
        .audio_outputs
        .iter()
        .map(|p| vec![0.0; p.channels.channels().count() * FRAMES])
        .collect();
    let mut writable: Vec<PlanesMut<'_, f32>> = outputs
        .iter_mut()
        .zip(&ports.audio_outputs)
        .map(|(data, p)| PlanesMut::new(data, p.channels.channels()).expect("planes"))
        .collect();
    let block = || Process::new(Samples::new(FRAMES)).audio_in(&views);
    audio_thread(|| processor.send(block())).expect("sent");
    controller.set(id, half).expect("set");
    audio_thread(|| processor.recv_deadline(far(), &mut writable, &mut out)).expect("a block");
    // The block that is answered was sent before the value was set.
    assert_eq!(controller.pending(), [(id, half)]);
    audio_thread(|| processor.send(block())).expect("sent");
    audio_thread(|| processor.recv_deadline(far(), &mut writable, &mut out)).expect("a block");
    assert_eq!(controller.pending(), []);
}

/// The shared plugin's `Gain` and `Script` parameters, and the values of `Script` that make it refuse what follows.
const GAIN: u32 = 0;
const SCRIPT: u32 = 4;
/// Values the plugin changed by itself.
const VALUES_CHANGED: u8 = 8;
const REFUSE_LOAD: u8 = 43;
const REFUSE_SET: u8 = 74;
/// The value of `Script` that has the plugin open a gesture on `Gain` in a block.
const EDIT_OPEN: u8 = 25;

/// A state of the shared plugin that sets its trigger, which says what it refuses from then on.
fn refusing(trigger: u8) -> State {
    let mut saved = Saved::default();
    saved.values[SCRIPT as usize] = f64::from(trigger) / 255.0;
    let mut state = State::default();
    state.component = transcript::encode(&saved);
    state
}

fn normalized(value: f64) -> Normalized {
    Normalized::new(value).expect("in range")
}

/// The shared plugin, active.
fn shared(
    server: &Server,
    plugin_files: &PluginFiles,
    format: Format,
) -> (Controller, Processor<f32>) {
    let (controller, processor, _) = shared_reported(server, plugin_files, format);
    (controller, processor)
}

fn shared_reported(
    server: &Server,
    plugin_files: &PluginFiles,
    format: Format,
) -> (Controller, Processor<f32>, Reports) {
    let (mut plugin, reports) = reported(server, &plugin_files.shared(format), &host());
    let setup = crate::fault::setup_of(&mut plugin);
    let (controller, processor) = get(plugin.activate::<f32>(setup));
    (controller, processor, reports)
}

#[test]
fn a_value_the_edit_controller_refuses_is_a_notice() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut controller, processor, mut reports) =
        shared_reported(&server, &plugin_files, Format::Vst3);
    get(controller.restore(&refusing(REFUSE_SET), StatePurpose::Project));
    drop(taken(&mut reports));
    let id = ParamId::new(GAIN);
    controller
        .set(id, Normalized::new(0.5).expect("in range"))
        .expect("recorded");
    // Answered after the value was told.
    get(controller.save(StatePurpose::Project));
    let notices = taken(&mut reports);
    assert!(notices.contains(&Notice::SetRefused { id }), "{notices:?}");
    get(controller.close(processor));
}

/// The server sets the values of a restore itself, and the reply names one the edit controller refuses.
#[test]
fn a_restored_value_the_edit_controller_refuses_is_in_the_reply() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut controller, processor, _reports) =
        shared_reported(&server, &plugin_files, Format::Vst3);
    let id = ParamId::new(GAIN);
    let mut state = refusing(REFUSE_SET);
    state.pending = vec![(id, Normalized::new(0.5).expect("in range"))];
    let refused = get(controller.restore(&state, StatePurpose::Project));
    let ids: Vec<ParamId> = refused.iter().map(|&(id, _)| id).collect();
    assert_eq!(ids, [id]);
    assert_eq!(controller.pending(), []);
    get(controller.close(processor));
}

/// The activation the server refuses has satisfied nothing: what the app had not taken is still there.
#[test]
fn an_activation_that_fails_leaves_the_notices_unread() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(Format::Clap), &host());
    drop(taken(&mut reports));
    get(plugin.restore(&refusing(VALUES_CHANGED), StatePurpose::Project));
    let mut setup = crate::fault::setup_of(&mut plugin);
    setup.layout = Layout::default();
    let failed = answer(plugin.activate::<f32>(setup)).expect_err("no ports in the layout");
    let (plugin, _) = failed.into_parts();
    let _plugin = plugin.expect("the server is there");
    assert_eq!(
        taken(&mut reports),
        [Notice::ParamsChanged {
            values: true,
            info: false
        }]
    );
}

/// A value set before the answer to a restore is newer than the restored one, and stays.
#[test]
fn a_value_set_before_a_restore_is_answered_stays() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in [Format::Clap, Format::Vst3] {
        let (mut controller, processor) = shared(&server, &plugin_files, format);
        let mut state = get(controller.save(StatePurpose::Project));
        let id = ParamId::new(GAIN);
        state.pending = vec![(id, normalized(0.25))];
        let restored = controller.restore(&state, StatePurpose::Project);
        controller.set(id, normalized(0.75)).expect("a value");
        assert!(get(restored).is_empty(), "{format}");
        assert_eq!(controller.pending(), [(id, normalized(0.75))], "{format}");
        get(controller.close(processor));
    }
}

/// The values of a restore not yet answered are among those a deactivation gives back.
#[test]
fn a_deactivation_gives_back_the_values_of_a_restore_not_yet_answered() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in [Format::Clap, Format::Vst3] {
        let (mut controller, processor) = shared(&server, &plugin_files, format);
        let mut state = get(controller.save(StatePurpose::Project));
        state.pending = vec![(ParamId::new(GAIN), normalized(0.25))];
        let restored = controller.restore(&state, StatePurpose::Project);
        let deactivated = get(controller.deactivate(processor));
        drop(restored);
        let mut plugin = deactivated.plugin;
        // VST 3 has them from the flush that a deactivation makes first.
        if format == Format::Vst3 {
            assert_eq!(deactivated.pending, [], "{format}");
            let saved = get(plugin.save(StatePurpose::Project));
            let saved = transcript::parse(&saved.component).expect("a transcript");
            assert_eq!(saved.values[GAIN as usize], 0.25);
        } else {
            assert_eq!(deactivated.pending, state.pending, "{format}");
        }
        get(plugin.close());
    }
}

#[test]
fn a_restore_that_fails_leaves_the_values_pending() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut controller, processor) = shared(&server, &plugin_files, Format::Clap);
    get(controller.restore(&refusing(REFUSE_LOAD), StatePurpose::Project));
    let set = [(ParamId::new(GAIN), Normalized::new(0.5).expect("in range"))];
    controller.set(set[0].0, set[0].1).expect("recorded");
    let error =
        answer(controller.restore(&refusing(0), StatePurpose::Project)).expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(controller.pending(), set);
    get(controller.close(processor));
}

/// Which messages a VST 3 plugin has given parameters is not known to the client: the server's processor refuses one
/// it has given none, and counts it.
#[test]
fn what_the_plugin_does_not_take_is_counted_by_the_server() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor) = shared(&server, &plugin_files, Format::Vst3);
    let unmapped = Event::Midi {
        port: 0,
        channel: 0,
        message: Message::ControlChange {
            controller: ControllerNumber::new(75).expect("a controller"),
            value: U7::MAX,
        },
    };
    audio_thread(|| {
        processor
            .push_event(Timed::new(Samples::ZERO, unmapped))
            .expect("the client takes it");
    });
    run_block(&mut processor);
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    drop(controller);
}

#[test]
fn a_block_that_does_not_fit_is_invalid_input() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor, release) = waiting(&server, &plugin_files, "misfit");
    release.now();
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    audio_thread(|| {
        // Refused before anything is sent: longer than the largest block, and an input the plugin does not have.
        let long = processor.send(Process::new(Samples::new(FRAMES + 1)));
        assert_eq!(long.expect_err("too long").kind(), ErrorKind::InvalidInput);
        let silence = [0.0_f32; FRAMES];
        let extra = [Planes::new(&silence, ChannelCount::MONO).expect("planes")];
        let block = Process::new(Samples::new(FRAMES)).audio_in(&extra);
        let error = processor.send(block).expect_err("no such input");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);

        // An output view too few is found at the receive, and the answer stays owed.
        send(&mut processor).expect("sent");
        let error = processor
            .recv_deadline(far(), &mut [], &mut out)
            .expect_err("no view");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        receive(&mut processor, far(), &mut audio, &mut out).expect("still owed");
    });
    assert_eq!(processor.counts().blocks_lost, Losses::refused(2));
    drop(controller);
}

fn run_block(processor: &mut Processor<f32>) {
    let mut left = vec![0.0; FRAMES * 2];
    let mut out = Output::new(&tutti_plugin_client::tutti_plugin_types::Capacity::default());
    audio_thread(|| {
        let input = [0.0; FRAMES * 2];
        let inputs = [Planes::new(&input, ChannelCount::STEREO).expect("planes")];
        let mut outputs = [PlanesMut::new(&mut left, ChannelCount::STEREO).expect("planes")];
        processor
            .send(Process::new(Samples::new(FRAMES)).audio_in(&inputs))
            .expect("a send");
        processor
            .recv_deadline(far(), &mut outputs, &mut out)
            .expect("a block");
    });
}

/// A VST 3 edit controller is told what a block gave the processor before its value is read: the answer is not older
/// than the block.
#[test]
fn a_value_read_after_a_block_is_the_blocks() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut controller, mut processor) = shared(&server, &plugin_files, Format::Vst3);
    let value = Normalized::new(0.625).expect("normalized");
    let change = tutti_plugin_client::tutti_plugin_types::ParamChange {
        id: ParamId::new(GAIN),
        value,
    };
    processor
        .push_param(Timed::new(Samples::ZERO, change))
        .expect("room");
    run_block(&mut processor);
    assert_eq!(get(controller.value(ParamId::new(GAIN))), value);
}

#[test]
fn a_gesture_ends_with_its_activation_and_with_the_server() {
    let plugin_files = PluginFiles::new();
    for end_by_kill in [false, true] {
        let server = server();
        let (mut controller, mut processor) = shared(&server, &plugin_files, Format::Clap);
        controller
            .set(
                ParamId::new(SCRIPT),
                Normalized::new(f64::from(EDIT_OPEN) / 255.0).expect("normalized"),
            )
            .expect("a value");
        let mut out = Output::new(&Default::default());
        audio_thread(|| {
            processor.flush().expect("a flush");
            processor
                .recv_deadline(far(), &mut [], &mut out)
                .expect("a flush's answer");
        });
        assert!(processor.in_gesture(ParamId::new(GAIN)));
        controller
            .set(ParamId::new(GAIN), Normalized::MAX)
            .expect("a value");
        assert!(processor.has_pending_values());
        if end_by_kill {
            server.kill();
            // The next call ends once the server is known to be gone.
            while processor.flush().is_ok() {
                let _ = processor.recv_deadline(far(), &mut [], &mut out);
            }
        } else {
            drop(controller);
        }
        assert!(
            !processor.in_gesture(ParamId::new(GAIN)) && !processor.has_pending_values(),
            "killed: {end_by_kill}"
        );
    }
}

/// More instances than the 1024 descriptors a Linux process may have open by default.
const MANY: usize = 1100;

/// Each active instance has shared memory of its own and an audio thread in the server, and keeps no descriptor open in
/// either process: more than a thousand load, activate, run a block and close.
#[test]
fn a_server_runs_a_thousand_plugins() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let file = plugin_files.shared(Format::Vst3);
    let mut plugins: Vec<_> = (0..MANY)
        .map(|_| {
            let mut plugin = load(&server, &file);
            let setup = crate::fault::setup_of(&mut plugin);
            get(plugin.activate::<f32>(setup))
        })
        .collect();
    for (_, processor) in &mut plugins {
        run_block(processor);
    }
    for (controller, processor) in plugins {
        get(controller.close(processor));
    }
}

/// The second block follows the first too closely for the server to wake its main thread for what it left, so the value
/// is read before any wake: the server gives its controller what the blocks left before it reads one.
#[test]
fn a_value_read_right_after_a_block_is_the_blocks() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (mut controller, mut processor) = shared(&server, &plugin_files, Format::Vst3);
    let id = ParamId::new(GAIN);
    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES * 2];
    for value in [0.25, 0.75] {
        let value = Normalized::new(value).expect("in range");
        let change = tutti_plugin_client::tutti_plugin_types::ParamChange { id, value };
        audio_thread(|| {
            let input = [0.0_f32; FRAMES * 2];
            let inputs = [Planes::new(&input, ChannelCount::STEREO).expect("planes")];
            processor
                .push_param(Timed::new(Samples::ZERO, change))
                .expect("room");
            processor
                .send(Process::new(Samples::new(FRAMES)).audio_in(&inputs))
                .expect("sent");
            let mut outputs = [PlanesMut::new(&mut audio, ChannelCount::STEREO).expect("planes")];
            processor
                .recv_deadline(far(), &mut outputs, &mut out)
                .expect("a block");
        });
        if value.get() == 0.75 {
            assert_eq!(get(controller.value(id)), value);
        }
    }
    drop(controller);
}

/// An Audio Unit has a value once the server has set it, so a flush, which gives such a unit
/// nothing, still brings the mark: an app that runs no block is not left flushing.
#[cfg(all(target_os = "macos", feature = "au"))]
#[test]
fn a_flush_brings_the_mark_of_an_audio_units_value() {
    use tutti_plugin_client::Report;
    use tutti_plugin_client::tutti_plugin_types::Setup;
    use tutti_plugin_client::tutti_units::SampleRate;
    use tutti_plugin_db::PluginId;

    let server = server();
    // Apple's delay, a version 2 unit.
    let id: PluginId = "au:aufx/dely/appl".parse().expect("an id");
    let (mut unit, mut reports) = get(server.load(id, &host()));
    let ports = get(unit.ports());
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        Layout::default_for(&ports),
    );
    let (mut controller, mut processor) = get(unit.activate::<f32>(setup));
    let param = controller
        .check_writable()
        .into_iter()
        .find_map(|(id, can)| can.is_ok().then_some(id))
        .expect("a writable parameter");
    let given = controller.set(param, Normalized::MIN).expect("set");

    processor.flush().expect("sent");
    let mut out = Output::new(&Default::default());
    processor
        .recv_deadline(Instant::now() + LIMIT, &mut [], &mut out)
        .expect("a reply");

    let until = Instant::now() + LIMIT;
    let mut seen = Vec::new();
    while !seen
        .iter()
        .any(|report| matches!(report, Report::ValuesTaken(mark) if *mark >= given))
    {
        assert!(Instant::now() < until, "not among {seen:?}");
        match reports.try_next() {
            Some(report) => seen.push(report),
            None => thread::yield_now(),
        }
    }
    assert_eq!(get(controller.value(param)), Normalized::MIN);
}

/// Apple's own delay has the pending value of a restored state, over what the state's bytes hold.
#[cfg(all(target_os = "macos", feature = "au"))]
#[test]
fn an_audio_unit_has_the_pending_value_of_a_restored_state() {
    use tutti_plugin_client::tutti_plugin_types::Setup;
    use tutti_plugin_client::tutti_units::SampleRate;
    use tutti_plugin_db::PluginId;

    let server = server();
    let id: PluginId = "au:aufx/dely/appl".parse().expect("an id");
    let (mut unit, _reports) = get(server.load(id, &host()));
    let ports = get(unit.ports());
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        Layout::default_for(&ports),
    );
    let (mut controller, mut processor) = get(unit.activate::<f32>(setup));
    let param = controller
        .check_writable()
        .into_iter()
        .find_map(|(id, can)| can.is_ok().then_some(id))
        .expect("a writable parameter");

    // A state whose bytes hold the one end of the range and whose pending value is the other.
    controller.set(param, Normalized::MAX).expect("set");
    run_block(&mut processor);
    let mut state = get(controller.save(StatePurpose::Project));
    state.pending = vec![(param, Normalized::MIN)];
    let refused = get(controller.restore(&state, StatePurpose::Project));
    assert!(refused.is_empty(), "{refused:?}");

    run_block(&mut processor);
    // Nothing is pending, so the answer is the unit's own.
    assert_eq!(controller.pending(), []);
    assert_eq!(get(controller.value(param)), Normalized::MIN);
}
