//! The host over the Audio Units that macOS has: a delay, a low-pass, a reverb and a sampled synth, all of version 2.

use std::cell::Cell;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use objc2_app_kit::NSApplication;
use objc2_foundation::{NSDate, NSRunLoop};
use tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_host::raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
use tutti_plugin_host::tutti_au::Component;
use tutti_plugin_host::tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_host::tutti_units::{Normalized, SampleRate, Samples, Velocity};
use tutti_plugin_host::{
    AudioUnitProcess, Controller, ErrorKind, MainThreadMarker, Output, Plugin, Process, Processor,
    TryWaitError,
};
use tutti_plugin_types::{
    Capacity, EditKind, Error, Event, Host, Layout, Notice, ParamChange, ParamFlags, ParamId,
    ParamInfo, PresetLocation, Setup, State, StatePurpose,
};

trials!(
    a_unit_loads_by_its_id_and_the_host_is_woken,
    an_id_the_system_lacks_is_not_found,
    a_reply_that_was_taken_is_gone,
    a_delay_has_two_audio_ports_and_a_synth_an_event_input,
    a_parameter_starts_at_its_default,
    a_value_the_unit_has_no_text_for_is_refused,
    a_value_set_on_the_controller_is_applied_at_once,
    a_dry_delay_passes_its_input,
    a_value_set_on_the_controller_waits_for_a_block,
    a_value_set_on_the_processor_goes_with_the_next_block,
    a_note_sounds_until_its_release,
    a_state_brings_the_values_back,
    a_preset_the_plugin_lacks_is_not_found,
    a_plugin_that_has_no_f64_is_given_back,
    a_value_set_on_the_controller_is_newer_than_one_the_processor_still_has,
    a_restore_drops_a_value_the_processor_still_has_and_a_failed_one_keeps_it,
    an_editor_on_its_way_ends_with_its_plugin,
    a_panic_of_the_apps_wake_is_counted,
    a_preset_with_a_nul_is_refused,
    a_short_largest_block_activates_and_is_still_the_limit,
    a_state_of_another_unit_is_refused,
    a_restore_while_active_tells_of_the_new_values,
    the_echo_of_a_push_from_before_a_restore_is_no_edit,
    a_preset_while_active_tells_of_its_values,
    a_value_set_after_a_preset_outlasts_the_units_edits_of_it,
    a_pushed_value_is_no_gesture,
    a_unit_that_moves_itself_back_to_a_pushed_value_says_so,
);

thread_local! {
    /// Where the running trial's units are to be.
    static PROCESS: Cell<AudioUnitProcess> = const { Cell::new(AudioUnitProcess::SystemDefault) };
}

fn ask_for(process: AudioUnitProcess) {
    PROCESS.set(process);
}

/// A load of `id` where the running trial asks for its units.
fn begin_load(id: PluginId, host: &Host) -> tutti_plugin_host::Reply<Plugin> {
    Plugin::load_in(id, host, PROCESS.get(), main_thread())
}

/// Turns the main thread's run loop, by which a unit's answers and notices come, until `done`.
fn turn_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}");
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.01);
        NSRunLoop::mainRunLoop().runUntilDate(&soon);
    }
}

fn turn_for(duration: Duration) {
    let until = Instant::now() + duration;
    turn_until("time stands", || Instant::now() >= until);
}

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("a trial runs on the main thread")
}

/// The error of a call that failed.
fn failure<T: std::fmt::Debug>(answer: Result<T, TryWaitError>) -> Error {
    match answer.expect_err("the call failed") {
        TryWaitError::Failed(error) => error,
        TryWaitError::Pending => panic!("no answer at once"),
    }
}

const DELAY: &str = "au:aufx/dely/appl";
const SYNTH: &str = "au:aumu/dls /appl";
const LOWPASS: &str = "au:aufx/lpas/appl";
const REVERB: &str = "au:aufx/mrev/appl";
const FRAMES: usize = 256;

fn id(text: &str) -> PluginId {
    text.parse().expect("an id")
}

fn load(text: &str) -> Plugin {
    load_with(text, || {})
}

/// [`load`] of a unit that may not load.
fn try_load(text: &str) -> Result<Plugin, String> {
    let (wake, woken) = mpsc::channel();
    let host = Host::new("host", "1").with_notify(move || {
        let _ = wake.send(());
    });
    let mut reply = begin_load(id(text), &host);
    turn_until("the host is not woken", || woken.try_recv().is_ok());
    reply
        .try_wait()
        .map_err(|error| format!("does not load: {error:?}"))
}

/// The unit, with a notify function that runs `after` it has told of the unit.
fn load_with(text: &str, after: fn()) -> Plugin {
    let (wake, woken) = mpsc::channel();
    let host = Host::new("host", "1").with_notify(move || {
        let _ = wake.send(());
        after();
    });
    let mut reply = begin_load(id(text), &host);
    turn_until("the host is not woken", || woken.try_recv().is_ok());
    reply.try_wait().expect("the unit loads")
}

/// AUDelay's parameters are known by their ranges (`AudioUnitParameters.h`), as the system translates their names: the
/// wet mix is in percent, 50 at first.
const MIX: (f64, f64) = (0.0, 100.0);

fn param(plugin: &mut Plugin, range: (f64, f64)) -> ParamInfo {
    let list = params(plugin.params());
    let ranges: Vec<_> = list
        .iter()
        .map(|p| (p.range().start(), p.range().end()))
        .collect();
    let index = ranges.iter().position(|r| *r == range);
    let index = index.unwrap_or_else(|| panic!("no parameter of {range:?}: {ranges:?}"));
    list[index].clone()
}

fn params(list: Result<Vec<Result<ParamInfo, Error>>, Error>) -> Vec<ParamInfo> {
    let list = list.expect("a list");
    list.into_iter().map(|p| p.expect("a parameter")).collect()
}

fn activate(plugin: Plugin) -> (Controller, Processor<f32>) {
    let setup = setup(plugin);
    setup.0.activate(setup.1).expect("the unit activates")
}

fn setup(mut plugin: Plugin) -> (Plugin, Setup) {
    let layout = Layout::default_for(&plugin.ports().expect("ports"));
    let block = MaxBlock::new(Samples::new(FRAMES)).expect("a block");
    (plugin, Setup::new(SampleRate::HZ_48000, block, layout))
}

/// A stereo block of `input` in every sample, or of no input port; the first channel of the output.
fn block(processor: &mut Processor<f32>, input: Option<f32>) -> Vec<f32> {
    let samples = [input.unwrap_or_default(); 2 * FRAMES];
    let inputs: Vec<Planes<'_, f32>> = input
        .map(|_| Planes::new(&samples, ChannelCount::STEREO).expect("planes"))
        .into_iter()
        .collect();
    let mut out = vec![0.0; 2 * FRAMES];
    let mut outputs = [PlanesMut::new(&mut out, ChannelCount::STEREO).expect("planes")];
    let call = Process::new(Samples::new(FRAMES))
        .audio_in(&inputs)
        .audio_out(&mut outputs);
    processor
        .process(call, &mut Output::new(&Capacity::default()))
        .expect("a block");
    out.truncate(FRAMES);
    out
}

fn change(id: ParamId, value: f64) -> ParamChange {
    ParamChange {
        id,
        value: Normalized::new(value).expect("a value"),
    }
}

fn near(a: Normalized, b: f64) {
    assert!((a.get() - b).abs() < 1e-4, "{a:?} is not {b}");
}

fn a_unit_loads_by_its_id_and_the_host_is_woken() {
    let plugin = load(DELAY);
    assert_eq!(plugin.format(), Format::Au);
    assert_eq!(plugin.plugin_id(), id(DELAY));
    assert_eq!(plugin.name(), "AUDelay");
}

fn a_panic_of_the_apps_wake_is_counted() {
    let plugin = load_with(DELAY, || panic!("the app's wake"));
    let (controller, processor) = activate(plugin);
    let start = Instant::now();
    // The load told of the unit before the panic of the notify function was caught.
    while controller.counts().panics == 0 {
        assert!(start.elapsed() < Duration::from_secs(20), "no panic");
        thread::yield_now();
    }
    controller.close(processor).expect("closed");
}

fn a_preset_with_a_nul_is_refused() {
    let mut plugin = load(DELAY);
    let file = PresetLocation::File("/a\0b.aupreset".into());
    for (location, key) in [(PresetLocation::Plugin, Some("0\0")), (file, None)] {
        let error = plugin.load_preset(location, key).expect_err("a NUL");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    }
}

fn an_id_the_system_lacks_is_not_found() {
    let mut reply = begin_load(id("au:aufx/none/appl"), &Host::new("h", "1"));
    assert_eq!(failure(reply.try_wait()).kind(), ErrorKind::NotFound);
}

fn a_reply_that_was_taken_is_gone() {
    let (wake, woken) = mpsc::channel();
    let host = Host::new("host", "1").with_notify(move || {
        let _ = wake.send(());
    });
    let mut reply = begin_load(id(DELAY), &host);
    turn_until("no wake", || woken.try_recv().is_ok());
    let _plugin = reply.try_wait().expect("the unit loads");
    let Err(TryWaitError::Failed(error)) = reply.try_wait() else {
        panic!("a second answer");
    };
    assert_eq!(error.kind(), ErrorKind::Gone);
}

fn a_delay_has_two_audio_ports_and_a_synth_an_event_input() {
    let ports = load(DELAY).ports().expect("ports");
    assert_eq!(
        (ports.audio_inputs.len(), ports.audio_outputs.len()),
        (1, 1)
    );
    assert!(ports.event_inputs.is_empty());

    let ports = load(SYNTH).ports().expect("ports");
    assert!(ports.audio_inputs.is_empty());
    assert_eq!(ports.event_inputs.len(), 1);
}

fn a_parameter_starts_at_its_default() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX);
    assert_eq!(mix.default_value(), 50.0);
    near(plugin.value(mix.id()).expect("a value"), 0.5);
}

fn a_value_the_unit_has_no_text_for_is_refused() {
    let mut plugin = load(DELAY);
    let id = params(plugin.params())[0].id();
    let error = plugin
        .value_to_text(id, Normalized::new(0.5).unwrap())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused);
}

fn a_value_set_on_the_controller_is_applied_at_once() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, _processor) = activate(plugin);
    controller
        .set(mix, Normalized::new(0.25).unwrap())
        .expect("a set");
    near(controller.value(mix).expect("a value"), 0.25);
    assert!(controller.pending().is_empty());
}

fn a_dry_delay_passes_its_input() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    controller.set(mix, Normalized::MIN).expect("a set");
    let mut last = Vec::new();
    // The unit smooths the mix.
    for _ in 0..200 {
        last = block(&mut processor, Some(0.5));
    }
    assert!(last.iter().all(|s| (s - 0.5).abs() < 1e-3), "{last:?}");
}

/// The unit has the value at once, and is heard with it only in a block: an app that sends none has to send one.
fn a_value_set_on_the_controller_waits_for_a_block() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    block(&mut processor, Some(0.0));
    assert!(!processor.has_pending_values());
    let value = Normalized::new(0.75).expect("in range");
    controller
        .set(mix, value)
        .expect("the parameter is writable");
    near(controller.value(mix).expect("a value"), 0.75);
    for _ in 0..2 {
        assert!(processor.has_pending_values());
    }
    block(&mut processor, Some(0.0));
    assert!(!processor.has_pending_values());
    let ended = controller.deactivate(processor).expect("it deactivates");
    assert_eq!(ended.pending, []);
}

fn a_value_set_on_the_processor_goes_with_the_next_block() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    processor.set_value(change(mix, 0.75)).expect("room");
    let mut out = Output::new(&Capacity::default());
    processor.flush(&mut out).expect("a flush");
    assert!(processor.has_pending_values());
    near(controller.value(mix).expect("a value"), 0.5);

    block(&mut processor, Some(0.0));
    assert!(!processor.has_pending_values());
    // The state is made where the unit is, and has what the block just gave.
    let state = controller.save(StatePurpose::Project).expect("a state");
    turn_until_reads(&mut controller, mix, 0.75);

    let at = Timed::new(Samples::new(100), change(mix, 0.1));
    processor.push_param(at).expect("room");
    block(&mut processor, Some(0.0));
    turn_until_reads(&mut controller, mix, 0.1);

    controller
        .restore(&state, StatePurpose::Project)
        .expect("the unit's own state");
    near(controller.value(mix).expect("a value"), 0.75);
}

/// Turns the main thread's run loop until the parameter reads `value`. A unit in another process is read through an
/// object of the system's, which is told of what a block gave the unit a moment after the block: a reading made at
/// once can still be the value from before.
fn turn_until_reads(controller: &mut Controller, id: ParamId, value: f64) {
    turn_until("the value of the block is read", || {
        (controller.value(id).expect("a value").get() - value).abs() < 1e-4
    });
}

fn a_note_sounds_until_its_release() {
    let (_controller, mut processor) = activate(load(SYNTH));
    let loudest = |out: &[f32]| out.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    let silent = block(&mut processor, None);
    assert_eq!(loudest(&silent), 0.0);

    let (port, channel, key) = (0, 0, NoteNumber::new(60).unwrap());
    let velocity = Velocity::new(1.0).unwrap();
    let on = Event::NoteOn {
        port,
        channel,
        key,
        velocity,
        id: None,
    };
    processor
        .push_event(Timed::new(Samples::new(10), on))
        .expect("room");
    let mut sounding = 0.0_f32;
    for _ in 0..20 {
        sounding = sounding.max(loudest(&block(&mut processor, None)));
    }
    assert!(sounding > 0.01, "{sounding}");
}

fn a_state_brings_the_values_back() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, processor) = activate(plugin);
    controller
        .set(mix, Normalized::new(0.25).unwrap())
        .expect("a set");
    let state = controller.save(StatePurpose::Project).expect("a state");
    controller
        .set(mix, Normalized::new(0.9).unwrap())
        .expect("a set");
    let mut plugin = controller.deactivate(processor).expect("a stop").plugin;
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    near(plugin.value(mix).expect("a value"), 0.25);

    let error = load(DELAY)
        .restore(
            &tutti_plugin_types::State::new(b"no state".to_vec()),
            StatePurpose::Project,
        )
        .expect_err("no state");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

fn a_preset_the_plugin_lacks_is_not_found() {
    let mut plugin = load(DELAY);
    let error = plugin
        .load_preset(PresetLocation::Plugin, Some("77"))
        .expect_err("no such preset");
    assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
    let error = plugin
        .load_preset("/absent/x.aupreset", None)
        .expect_err("no such file");
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
}

fn a_plugin_that_has_no_f64_is_given_back() {
    let (plugin, setup) = setup(load(DELAY));
    let failed = plugin.activate::<f64>(setup).expect_err("32-bit only");
    assert_eq!(failed.error().kind(), ErrorKind::Unsupported);
    let (plugin, _) = failed.into_parts();
    let (_controller, mut processor) = activate(plugin);
    block(&mut processor, Some(0.0));
}

fn a_value_set_on_the_controller_is_newer_than_one_the_processor_still_has() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    let older = Normalized::new(0.75).expect("in range");
    processor
        .set_value(ParamChange {
            id: mix,
            value: older,
        })
        .expect("the parameter is writable");
    let newer = Normalized::new(0.25).expect("in range");
    controller
        .set(mix, newer)
        .expect("the parameter is writable");
    block(&mut processor, Some(0.0));
    assert!(!processor.has_pending_values());
    near(controller.value(mix).expect("a value"), 0.25);
    let ended = controller.deactivate(processor).expect("it deactivates");
    assert_eq!(ended.pending, []);
}

fn a_restore_drops_a_value_the_processor_still_has_and_a_failed_one_keeps_it() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    let state = controller.save(StatePurpose::Project).expect("a state");
    let value = Normalized::new(0.75).expect("in range");
    processor
        .set_value(ParamChange { id: mix, value })
        .expect("the parameter is writable");
    let garbage = State::new(vec![1, 2, 3]);
    controller
        .restore(&garbage, StatePurpose::Project)
        .expect_err("no state");
    assert!(processor.has_pending_values());
    controller
        .restore(&state, StatePurpose::Project)
        .expect("the unit's own state");
    assert!(!processor.has_pending_values());
    block(&mut processor, Some(0.0));
    near(controller.value(mix).expect("a value"), 0.5);
}

/// A window that no view gets into: the plugin is gone before it has one.
struct NoWindow;

impl HasWindowHandle for NoWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

fn an_editor_on_its_way_ends_with_its_plugin() {
    // Apple's view of a unit in another process needs the application object.
    let main = objc2::MainThreadMarker::new().expect("the main thread");
    let _application = NSApplication::sharedApplication(main);
    let mut plugin = load(DELAY);
    let mut editor = plugin.editor().expect("Apple's delay has a view");
    let mut reply = editor.open_in(NoWindow, 1.0, |_| true);
    assert!(editor.is_open());
    drop(plugin);
    let error = failure(reply.try_wait());
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}

/// A separate unit may refuse a short largest block at a high rate, which the host hides: the app's
/// largest block is taken, and is still the longest the processor renders.
fn a_short_largest_block_activates_and_is_still_the_limit() {
    const SHORT: usize = 32;
    for unit in [DELAY, LOWPASS] {
        let (plugin, mut setup) = setup(load(unit));
        setup.sample_rate = SampleRate::new(96_000.0).expect("a rate");
        setup.max_block = MaxBlock::new(Samples::new(SHORT)).expect("a block");
        let (controller, mut processor) = plugin.activate::<f32>(setup).expect("it activates");
        let input = [0.25; 2 * (SHORT + 1)];
        let mut out = [0.0; 2 * (SHORT + 1)];
        for (frames, is_taken) in [(SHORT, true), (SHORT + 1, false)] {
            let inputs = [Planes::new(&input[..2 * frames], ChannelCount::STEREO).expect("planes")];
            let mut outputs =
                [PlanesMut::new(&mut out[..2 * frames], ChannelCount::STEREO).expect("planes")];
            let call = Process::new(Samples::new(frames))
                .audio_in(&inputs)
                .audio_out(&mut outputs);
            let result = processor.process(call, &mut Output::new(&Capacity::default()));
            match result {
                Ok(_) => assert!(is_taken, "{unit}: a block of {frames} was taken"),
                Err(error) => {
                    assert!(!is_taken, "{unit}: {error}");
                    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
                }
            }
        }
        controller.close(processor).expect("closed");
    }
}

/// A unit of version 2 in this process says so itself; of a separate one the host has to.
fn a_state_of_another_unit_is_refused() {
    let (mut synth, synth_processor) = activate(load(SYNTH));
    let states = [StatePurpose::Project, StatePurpose::Preset]
        .map(|purpose| (purpose, synth.save(purpose).expect("a state")));
    synth.close(synth_processor).expect("closed");

    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, processor) = activate(plugin);
    controller
        .set(mix, Normalized::new(0.25).unwrap())
        .expect("a set");
    for (purpose, state) in &states {
        let error = controller
            .restore(state, *purpose)
            .expect_err("another unit's");
        assert_eq!(error.kind(), ErrorKind::Refused, "{purpose:?}: {error}");
    }
    let file = std::env::temp_dir().join(format!("tutti-au-{}.aupreset", std::process::id()));
    std::fs::write(&file, &states[1].1.component).expect("a file");
    let result = controller.load_preset(PresetLocation::File(file.clone()), None);
    std::fs::remove_file(&file).expect("the file goes");
    let error = result.expect_err("another unit's");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    near(controller.value(mix).expect("a value"), 0.25);
    controller.close(processor).expect("closed");
}

/// What the controller has to tell, once the unit's notices had the time to come.
fn told(controller: &mut Controller) -> Vec<Notice> {
    turn_for(Duration::from_millis(500));
    controller.take_notices()
}

fn has_new_values(notices: &[Notice]) -> bool {
    notices
        .iter()
        .any(|notice| matches!(notice, Notice::ParamsChanged { values: true, .. }))
}

/// No edit is the start or end of a gesture, and each one's value is what the parameter reads: an app that takes an
/// edit for the value it now has is not misled.
fn assert_edits_are_the_values(controller: &mut Controller, notices: &[Notice]) {
    for notice in notices {
        let Notice::Edit { id, kind } = notice else {
            continue;
        };
        let EditKind::Value(value) = kind else {
            panic!("a gesture: {notices:?}");
        };
        near(controller.value(*id).expect("a value"), value.get());
    }
}

/// Whether the unit has an edit of `id` for the host, which this takes from it: for a trial that has to know that
/// there was a report for the host to hold back.
fn unit_edited(controller: &mut Controller, id: ParamId) -> bool {
    turn_for(Duration::from_millis(500));
    let unit = controller.as_au_mut().expect("an Audio Unit");
    let address = unit
        .parameters()
        .iter()
        .find(|parameter| ParamId::from_name(parameter.key_path()) == id)
        .expect("the unit lists it")
        .address();
    unit.take_edits().iter().any(|edit| edit.address == address)
}

fn is_edit(notice: &Notice) -> bool {
    matches!(notice, Notice::Edit { .. })
}

/// Every parameter `params` lists, with the value it reads.
fn values(controller: &mut Controller) -> Vec<(ParamId, Normalized)> {
    let listed = controller.params().expect("the parameters");
    let params: Vec<ParamId> = listed
        .into_iter()
        .map(|param| param.expect("a parameter").id())
        .collect();
    params
        .into_iter()
        .map(|id| (id, controller.value(id).expect("a value")))
        .collect()
}

/// The report of a pushed value that is still unread when a state is restored is told from the
/// user's edits by what was given before the state, also where the state has that same value.
fn the_echo_of_a_push_from_before_a_restore_is_no_edit() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    let push = |processor: &mut Processor<f32>, value| {
        let at = Timed::new(Samples::new(10), change(mix, value));
        processor.push_param(at).expect("room");
        block(processor, Some(0.0));
    };
    push(&mut processor, 0.3);
    told(&mut controller);
    let state = controller.save(StatePurpose::Project).expect("a state");
    push(&mut processor, 0.7);
    told(&mut controller);
    // Reported, and read by no take before the restore.
    push(&mut processor, 0.3);
    turn_for(Duration::from_millis(500));
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let notices = told(&mut controller);
    assert!(!notices.iter().any(is_edit), "{notices:?}");
    controller.close(processor).expect("closed");
}

fn a_restore_while_active_tells_of_the_new_values() {
    // A unit in this process reports what a state loaded as edits; a separate one was seen to report none.
    {
        let mut plugin = load(DELAY);
        let mix = param(&mut plugin, MIX).id();
        let (mut controller, processor) = activate(plugin);
        let state = controller.save(StatePurpose::Project).expect("a state");
        controller
            .set(mix, Normalized::new(0.9).unwrap())
            .expect("a set");
        told(&mut controller);
        let unit = controller.as_au_mut().expect("an Audio Unit");
        let is_here = unit.is_loaded_in_process();
        controller
            .restore(&state, StatePurpose::Project)
            .expect("a restore");
        let is_reported = unit_edited(&mut controller, mix);
        assert!(
            !is_here || is_reported,
            "no report, so nothing below is shown"
        );
        controller.close(processor).expect("closed");
    }

    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, processor) = activate(plugin);
    // A range can move with the activation, as a filter's highest cutoff does with the sample rate, and the host
    // follows it at a take. Values read before and after one are not on the same scale.
    told(&mut controller);
    controller
        .set(mix, Normalized::new(0.25).unwrap())
        .expect("a set");
    let state = controller.save(StatePurpose::Project).expect("a state");
    let saved = values(&mut controller);
    controller
        .set(mix, Normalized::new(0.9).unwrap())
        .expect("a set");
    told(&mut controller);
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let notices = told(&mut controller);
    println!("{:?} after a state: {notices:?}", PROCESS.get());
    assert!(has_new_values(&notices), "{notices:?}");
    assert!(!notices.iter().any(is_edit), "{notices:?}");
    for ((id, now), (_, then)) in values(&mut controller).into_iter().zip(saved) {
        assert!(
            (now.get() - then.get()).abs() < 1e-3,
            "{id:?}: {now:?}, saved {then:?}"
        );
    }

    // A set right after a restore stands over what the unit says of the restore later.
    controller
        .set(mix, Normalized::new(0.9).unwrap())
        .expect("a set");
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    controller
        .set(mix, Normalized::new(0.7).unwrap())
        .expect("a set");
    let notices = told(&mut controller);
    assert_edits_are_the_values(&mut controller, &notices);
    near(controller.value(mix).expect("a value"), 0.7);
    controller.close(processor).expect("closed");
}

/// A factory preset of one of Apple's units, and a parameter a block can bring that it changes.
struct PresetChange {
    unit: String,
    preset: String,
    id: ParamId,
    /// The parameter's value before the preset.
    own: Normalized,
}

/// The first of Apple's installed effects whose factory preset changes a parameter a block can bring,
/// and is reported by it. Apple documents of no unit which that is, so they are looked through.
fn a_preset_that_changes_a_value() -> PresetChange {
    let mut looked_at = Vec::new();
    for component in Component::all() {
        let code = component.id();
        let (kind, maker) = (code.kind.to_string(), code.manufacturer.to_string());
        if maker != "appl" || kind != "aufx" {
            continue;
        }
        let unit = format!("au:{kind}/{}/{maker}", code.subtype);
        match preset_change_of(&unit) {
            Ok(found) => {
                println!(
                    "{:?}: {unit}, preset {}, changes {:?}",
                    PROCESS.get(),
                    found.preset,
                    found.id
                );
                return found;
            }
            Err(why) => looked_at.push(format!("{unit}: {why}")),
        }
    }
    panic!("no preset for the trial: {looked_at:#?}");
}

/// [`a_preset_that_changes_a_value`] of `unit`, or why it has none.
fn preset_change_of(unit: &str) -> Result<PresetChange, String> {
    let mut plugin = try_load(unit)?;
    let automatable: Vec<ParamId> = params(plugin.params())
        .iter()
        .filter(|info| info.flags().contains(ParamFlags::AUTOMATABLE))
        .map(ParamInfo::id)
        .collect();
    let read = |plugin: &mut Plugin| -> Vec<Option<Normalized>> {
        automatable
            .iter()
            .map(|&id| plugin.value(id).ok())
            .collect()
    };
    let before = read(&mut plugin);
    let presets = plugin.as_au_mut().expect("an Audio Unit").factory_presets();
    let found = presets.iter().find_map(|preset| {
        let preset = preset.number.to_string();
        plugin
            .load_preset(PresetLocation::Plugin, Some(&preset))
            .ok()?;
        let (id, own) = automatable
            .iter()
            .zip(before.iter().zip(read(&mut plugin)))
            .find_map(|(&id, (&then, now))| {
                let (then, now) = (then?, now?);
                ((then.get() - now.get()).abs() > 0.05).then_some((id, then))
            })?;
        Some((preset, id, own))
    });
    let Some((preset, id, own)) = found else {
        return Err(format!(
            "none of {} presets changes one of {} automatable parameters",
            presets.len(),
            automatable.len()
        ));
    };
    plugin.close().expect("closed");
    let (plugin, setup) = setup(try_load(unit)?);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup)
        .map_err(|failed| format!("does not activate: {failed:?}"))?;
    controller
        .load_preset(PresetLocation::Plugin, Some(&preset))
        .map_err(|error| format!("preset {preset} while active: {error}"))?;
    let is_reported = unit_edited(&mut controller, id);
    controller.close(processor).expect("closed");
    if !is_reported {
        return Err(format!(
            "preset {preset} changes {id:?}, and no report of it"
        ));
    }
    Ok(PresetChange {
        unit: unit.to_owned(),
        preset,
        id,
        own,
    })
}

fn a_preset_while_active_tells_of_its_values() {
    let (mut controller, mut processor) = activate(load(REVERB));
    block(&mut processor, Some(0.0));
    told(&mut controller);
    let before = values(&mut controller);
    controller
        .load_preset(PresetLocation::Plugin, Some("1"))
        .expect("a factory preset");
    let notices = told(&mut controller);
    println!("{:?} after a preset: {notices:?}", PROCESS.get());
    assert!(has_new_values(&notices), "{notices:?}");
    assert!(!notices.iter().any(is_edit), "{notices:?}");
    assert_ne!(values(&mut controller), before);
    controller.close(processor).expect("closed");
}

/// A unit tells of a preset's values again later, as edits. A value given to the processor since is the newer, and
/// still waits for its block when they come.
fn a_value_set_after_a_preset_outlasts_the_units_edits_of_it() {
    let PresetChange {
        unit,
        preset,
        id,
        own,
    } = a_preset_that_changes_a_value();
    let (mut controller, mut processor) = activate(load(&unit));
    block(&mut processor, Some(0.0));
    told(&mut controller);
    controller
        .load_preset(PresetLocation::Plugin, Some(&preset))
        .expect("a factory preset");
    processor
        .set_value(ParamChange { id, value: own })
        .expect("room");
    let notices = told(&mut controller);
    assert!(processor.has_pending_values(), "{notices:?}");
    block(&mut processor, Some(0.0));
    turn_until_reads(&mut controller, id, own.get());
    controller.close(processor).expect("closed");
}

/// A unit gives an event of a block back as an edit, later: it is no news, and does not undo what was set since.
fn a_pushed_value_is_no_gesture() {
    let mut plugin = load(DELAY);
    let mix = param(&mut plugin, MIX).id();
    let (mut controller, mut processor) = activate(plugin);
    let push = |processor: &mut Processor<f32>, value| {
        let at = Timed::new(Samples::new(10), change(mix, value));
        processor.push_param(at).expect("room");
        block(processor, Some(0.0));
    };
    block(&mut processor, Some(0.0));
    told(&mut controller);

    // Whether the unit says anything of a pushed value, read before the host does.
    push(&mut processor, 0.3);
    turn_for(Duration::from_millis(500));
    let unit = controller.as_au_mut().expect("an Audio Unit");
    let is_here = unit.is_loaded_in_process();
    let echoes = unit.take_edits();
    println!("{:?}: the echo of a push: {echoes:?}", PROCESS.get());
    // A separate unit was seen to report none.
    assert!(
        !is_here || !echoes.is_empty(),
        "no echo, so nothing below is shown"
    );

    push(&mut processor, 0.1);
    controller
        .set(mix, Normalized::new(0.6).unwrap())
        .expect("a set");
    let notices = told(&mut controller);
    assert!(!processor.in_gesture(mix), "{notices:?}");
    assert_edits_are_the_values(&mut controller, &notices);
    near(controller.value(mix).expect("a value"), 0.6);
    controller.close(processor).expect("closed");
}

/// The factory preset `number`, loaded behind the host's back, as a unit changes itself.
fn move_itself(controller: &mut Controller, number: isize) {
    let unit = controller.as_au_mut().expect("an Audio Unit");
    let preset = unit
        .factory_presets()
        .into_iter()
        .find(|preset| preset.number == number)
        .expect("the reverb has it");
    unit.set_current_preset(&preset).expect("it loads");
}

/// A change of the unit's own to a value the host pushed a while ago is still its news.
fn a_unit_that_moves_itself_back_to_a_pushed_value_says_so() {
    let (mut controller, mut processor) = activate(load(REVERB));
    let load = |controller: &mut Controller, key| {
        controller
            .load_preset(PresetLocation::Plugin, Some(key))
            .expect("a factory preset");
        told(controller);
        values(controller)
    };
    let first = load(&mut controller, "1");
    let second = load(&mut controller, "0");
    let (id, pushed, set) = first
        .iter()
        .zip(&second)
        .find_map(|(&(id, one), &(_, other))| {
            ((one.get() - other.get()).abs() > 0.05).then_some((id, one, other))
        })
        .expect("two presets differ");
    let at = Timed::new(Samples::ZERO, ParamChange { id, value: pushed });
    processor.push_param(at).expect("room");
    block(&mut processor, Some(0.0));
    controller.set(id, set).expect("a set");
    told(&mut controller);

    move_itself(&mut controller, 1);
    let notices = told(&mut controller);
    let is_told = notices.iter().any(|notice| {
        matches!(notice, Notice::Edit { id: edited, kind: EditKind::Value(value) }
            if *edited == id && (value.get() - pushed.get()).abs() < 1e-3)
    });
    assert!(is_told, "{pushed:?} of {id:?}: {notices:?}");
    controller.close(processor).expect("closed");
}
