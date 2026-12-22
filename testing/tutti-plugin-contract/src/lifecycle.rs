//! The cases of the lifecycle: `Plugin::activate`.

use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_plugin_host::{Controller, Failed, Plugin, Processor};
use tutti_plugin_types::{ErrorKind, Layout, Setup};
use tutti_shared_plugin::transcript::{Kind, Saved};
use tutti_units::{Latency, SampleRate, Samples, Tail};

use crate::cases::{
    Case, Ctx, close, configure, configure_controller, controller_transcripts, load, transcripts,
};
use crate::{Format, spec};

/// The lifecycle cases that apply to `format`: a case only a format can fail is listed for that format alone.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let common: [(&'static str, Case); 11] = [
        (
            "activation_reads_the_ports_back",
            activation_reads_the_ports_back,
        ),
        (
            "activation_tells_the_plugin_the_setup",
            activation_tells_the_plugin_the_setup,
        ),
        (
            "activation_switches_the_audio_ports",
            activation_switches_the_audio_ports,
        ),
        ("a_layout_can_leave_ports_off", a_layout_can_leave_ports_off),
        (
            "a_layout_that_does_not_fit_is_invalid_input",
            a_layout_that_does_not_fit_is_invalid_input,
        ),
        (
            "a_channel_map_the_plugin_does_not_declare_is_refused",
            a_channel_map_the_plugin_does_not_declare_is_refused,
        ),
        (
            "latency_and_tail_come_from_the_plugin",
            latency_and_tail_come_from_the_plugin,
        ),
        (
            "latency_and_tail_are_those_read_at_activation",
            latency_and_tail_are_those_read_at_activation,
        ),
        (
            "a_refused_activation_returns_the_plugin",
            a_refused_activation_returns_the_plugin,
        ),
        (
            "f64_is_a_width_the_plugin_may_decline",
            f64_is_a_width_the_plugin_may_decline,
        ),
        (
            "each_activation_tells_the_plugin_its_own_setup",
            each_activation_tells_the_plugin_its_own_setup,
        ),
    ];
    let only: Vec<(&'static str, Case)> = match format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![],
        // VST 3 has event buses a host switches on; CLAP has none.
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![("event_buses_are_switched_on", event_buses_are_switched_on)],
    };
    common.into_iter().chain(only).collect()
}

const RATE: f64 = 44_100.0;
const BLOCK: u32 = 256;

fn setup_with(layout: Layout, rate: SampleRate, block: u32) -> Setup {
    let block = MaxBlock::new(Samples::new(block as usize)).expect("a block");
    Setup::new(rate, block, layout)
}

/// The setup the cases use: 44.1 kHz, blocks of up to 256 frames and the layout a plugin has by default.
fn setup(ctx: &Ctx<'_>) -> Setup {
    setup_with(
        spec::default_layout(ctx.format),
        SampleRate::HZ_44100,
        BLOCK,
    )
}

fn activate(plugin: Plugin, setup: Setup) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup)
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"))
}

/// The activation of the witness with the setup the cases use.
fn activated(ctx: &Ctx<'_>) -> (Controller, Processor<f32>) {
    activate(load(ctx), setup(ctx))
}

/// The activation ends by being dropped: the processor first, as the binding asks.
fn end<F: Float>(controller: Controller, processor: Processor<F>) {
    drop(processor);
    drop(controller);
}

/// The plugin an activation that did not happen gave back, with the error.
fn refused(
    result: Result<(Controller, Processor<f32>), Failed<Plugin>>,
) -> (Plugin, tutti_plugin_types::Error) {
    match result {
        Ok(_) => panic!("the activation happened"),
        Err(failed) => failed.into_parts(),
    }
}

fn records(saved: &Saved, kinds: &[Kind]) -> Vec<(Kind, u32, f64)> {
    saved
        .records
        .iter()
        .filter(|r| kinds.contains(&r.kind))
        .map(|r| (r.kind, r.id, r.value))
        .collect()
}

fn port_records(saved: &Saved) -> Vec<(u32, f64)> {
    saved
        .of(Kind::PortActive)
        .map(|r| (r.id, r.value))
        .collect()
}

/// The activation says the ports the plugin declares and the layout it was given, which are the witness's.
fn activation_reads_the_ports_back(ctx: &Ctx<'_>) {
    let (controller, processor) = activated(ctx);
    let activation = controller.activation();
    assert_eq!(activation.ports(), &spec::ports(ctx.format));
    assert_eq!(activation.layout(), &spec::default_layout(ctx.format));
    end(controller, processor);
}

/// The plugin is told the rate and the largest block, and the smallest block is 1.
fn activation_tells_the_plugin_the_setup(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activated(ctx);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let told = records(&saved, &[Kind::MinBlock, Kind::Setup, Kind::Activate]);
    assert_eq!(told, spec::setup_records(ctx.format, BLOCK, RATE));
    end(controller, processor);
}

/// Every audio port is told whether it is on, in the order the layout lists them, inputs first.
fn activation_switches_the_audio_ports(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activated(ctx);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    assert_eq!(port_records(&saved), spec::default_port_records(ctx.format));
    end(controller, processor);
}

/// A layout can leave ports off: each is switched off, and the activation's layout is the one asked.
fn a_layout_can_leave_ports_off(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let ports = plugin.ports().expect("ports");
    let layout =
        Layout::new(&ports, vec![None, Some(ChannelMap::MONO)], vec![None]).expect("a layout");
    let (mut controller, processor) = activate(
        plugin,
        setup_with(layout.clone(), SampleRate::HZ_44100, BLOCK),
    );
    assert_eq!(controller.activation().layout(), &layout);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    assert_eq!(port_records(&saved), [(0, 0.0), (1, 1.0), (65536, 0.0)]);
    end(controller, processor);
}

/// A layout made for other ports than the plugin's is `InvalidInput` at the call, the plugin comes back as it was, and it
/// was told nothing.
fn a_layout_that_does_not_fit_is_invalid_input(ctx: &Ctx<'_>) {
    let plugin = load(ctx);
    let mut one = spec::ports(ctx.format);
    one.audio_inputs.truncate(1);
    let layout = Layout::default_for(&one);
    let (mut plugin, error) =
        refused(plugin.activate::<f32>(setup_with(layout, SampleRate::HZ_44100, BLOCK)));
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    assert!(
        std::error::Error::source(&error).is_some(),
        "the layout error is the cause"
    );
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        saved.of(Kind::Activate).count(),
        0,
        "the plugin was told nothing"
    );
    close(plugin);
}

/// A channel map other than the one a port declares is refused, naming the port, and the plugin comes back inactive.
fn a_channel_map_the_plugin_does_not_declare_is_refused(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let ports = plugin.ports().expect("ports");
    let layout = Layout::new(
        &ports,
        vec![Some(ChannelMap::MONO), None],
        vec![Some(ChannelMap::STEREO)],
    )
    .expect("a layout");
    let (mut plugin, error) =
        refused(plugin.activate::<f32>(setup_with(layout, SampleRate::HZ_44100, BLOCK)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(
        error.reason().starts_with("activate: audio input"),
        "{error}"
    );
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        saved.of(Kind::Activate).count(),
        0,
        "the plugin was not activated"
    );
    close(plugin);
}

/// The latency and the tail are what the plugin says when it is activated.
fn latency_and_tail_come_from_the_plugin(ctx: &Ctx<'_>) {
    assert_eq!(
        reported(ctx, 0),
        (
            Latency::ZERO,
            Tail::Finite(Samples::new(spec::DEFAULT_TAIL))
        )
    );
    assert_eq!(
        reported(ctx, spec::script::DELAY | spec::script::INFINITE_TAIL),
        (latency(), Tail::Unbounded)
    );
    assert_eq!(
        reported(ctx, spec::script::PAST_CAP_TAIL),
        (
            Latency::ZERO,
            Tail::Finite(Samples::new(spec::PAST_CAP_TAIL))
        )
    );
}

fn latency() -> Latency {
    Latency::new(Samples::new(spec::LATENCY as usize)).expect("a latency")
}

/// What an activation reports of a witness scripted with `word` before it was activated.
fn reported(ctx: &Ctx<'_>, word: u32) -> (Latency, Tail) {
    let mut plugin = load(ctx);
    configure(&mut plugin, word);
    let (controller, processor) = activate(plugin, setup(ctx));
    let found = (
        controller.activation().latency(),
        controller.activation().tail(),
    );
    end(controller, processor);
    found
}

/// A plugin that refuses to activate is handed back, inactive, with a `Refused` that says what the layer was doing; once
/// it takes the activation, the same plugin activates.
fn a_refused_activation_returns_the_plugin(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::REFUSE_ACTIVATE);
    let (mut plugin, error) = refused(plugin.activate::<f32>(setup(ctx)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(error.reason(), "activate: the plugin was not activated");
    assert!(
        std::error::Error::source(&error).is_some(),
        "the binding's error is the cause"
    );
    configure(&mut plugin, 0);
    let (controller, processor) = activate(plugin, setup(ctx));
    end(controller, processor);
}

/// A plugin that does not take 64-bit samples is `Unsupported` for them and is handed back; one that does is activated
/// for them, and the same plugin takes `f32`.
fn f64_is_a_width_the_plugin_may_decline(ctx: &Ctx<'_>) {
    let (controller, processor) = load(ctx)
        .activate::<f64>(setup(ctx))
        .unwrap_or_else(|e| panic!("f64: {e:?}"));
    end(controller, processor);
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::NO_F64);
    let failed = plugin
        .activate::<f64>(setup(ctx))
        .expect_err("the plugin declines f64");
    let (mut plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        saved.of(Kind::Activate).count(),
        0,
        "the plugin was not activated"
    );
    let (controller, processor) = activate(plugin, setup(ctx));
    end(controller, processor);
}

/// A plugin that changes its latency or tail while active is reported as it was read at activation.
fn latency_and_tail_are_those_read_at_activation(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activated(ctx);
    let before = (
        controller.activation().latency(),
        controller.activation().tail(),
    );
    configure_controller(
        &mut controller,
        spec::script::DELAY | spec::script::INFINITE_TAIL,
    );
    assert_eq!(
        (
            controller.activation().latency(),
            controller.activation().tail()
        ),
        before,
        "the plugin changed and the report did not"
    );
    end(controller, processor);
}

/// Each activation tells the plugin the setup it was given.
fn each_activation_tells_the_plugin_its_own_setup(ctx: &Ctx<'_>) {
    let wider = setup_with(spec::default_layout(ctx.format), SampleRate::HZ_96000, 1024);
    let (mut controller, processor) = activate(load(ctx), wider);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let told = records(&saved, &[Kind::MinBlock, Kind::Setup, Kind::Activate]);
    assert_eq!(told, spec::setup_records(ctx.format, 1024, 96_000.0));
    end(controller, processor);
}

/// Every event bus is switched on, in then out; an audio bus's switch is no event bus's.
#[cfg(feature = "vst3")]
fn event_buses_are_switched_on(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activated(ctx);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let seen: Vec<(u32, f64)> = saved
        .of(Kind::EventBusActive)
        .map(|r| (r.id, r.value))
        .collect();
    assert_eq!(seen, [(0, 1.0), (65536, 1.0)]);
    end(controller, processor);
}
