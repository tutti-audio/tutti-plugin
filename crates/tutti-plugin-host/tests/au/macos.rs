//! The host over the Audio Units that macOS has: a delay effect and a sampled synth, both of version 2.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_host::raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
use tutti_plugin_host::tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_host::tutti_units::{Normalized, SampleRate, Samples, Velocity};
use tutti_plugin_host::{
    Controller, ErrorKind, MainThreadMarker, Output, Plugin, Process, Processor, TryWaitError,
};
use tutti_plugin_types::{
    Capacity, Error, Event, Host, Layout, ParamChange, ParamId, ParamInfo, PresetLocation, Setup,
    State, StatePurpose,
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
);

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
const FRAMES: usize = 256;

fn id(text: &str) -> PluginId {
    text.parse().expect("an id")
}

fn load(text: &str) -> Plugin {
    load_with(text, || {})
}

/// The unit, with a notify function that runs `after` it has told of the unit.
fn load_with(text: &str, after: fn()) -> Plugin {
    let (wake, woken) = mpsc::channel();
    let host = Host::new("host", "1").with_notify(move || {
        let _ = wake.send(());
        after();
    });
    let mut reply = Plugin::load(id(text), &host, main_thread());
    woken
        .recv_timeout(Duration::from_secs(20))
        .expect("the host is woken");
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
    let mut reply = Plugin::load(id("au:aufx/none/appl"), &Host::new("h", "1"), main_thread());
    assert_eq!(failure(reply.try_wait()).kind(), ErrorKind::NotFound);
}

fn a_reply_that_was_taken_is_gone() {
    let (wake, woken) = mpsc::channel();
    let host = Host::new("host", "1").with_notify(move || {
        let _ = wake.send(());
    });
    let mut reply = Plugin::load(id(DELAY), &host, main_thread());
    woken.recv_timeout(Duration::from_secs(20)).expect("a wake");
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
    near(controller.value(mix).expect("a value"), 0.75);

    let at = Timed::new(Samples::new(100), change(mix, 0.1));
    processor.push_param(at).expect("room");
    block(&mut processor, Some(0.0));
    near(controller.value(mix).expect("a value"), 0.1);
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
    let mut plugin = load(DELAY);
    let mut editor = plugin.editor().expect("Apple's delay has a view");
    let mut reply = editor.open_in(NoWindow, 1.0, |_| true);
    assert!(editor.is_open());
    drop(plugin);
    let error = failure(reply.try_wait());
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}
