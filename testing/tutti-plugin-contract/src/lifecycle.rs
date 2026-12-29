//! The cases of the lifecycle: `Plugin::activate`, and `Controller::{deactivate, close}`.

use crate::hosting::{Controller, Plugin, Processor};
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock, Speaker, SpeakerArrangement};
use tutti_plugin_host::Failed;
use tutti_plugin_types::{
    Direction, ErrorKind, Host, Layout, PluginSource, Ports, ProcessMode, Setup,
};
use tutti_shared_plugin::transcript::{Kind, Saved};
use tutti_units::{Latency, SampleRate, Samples, Tail};

use crate::cases::{
    Case, CaseContext, chain, close, configure, configure_controller, controller_transcripts,
    deactivate, load, transcripts, trigger_plugin, try_load,
};
use crate::{Format, spec};

/// The lifecycle cases that apply to `format`: a case only a format can fail is listed for that format alone.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let common: [(&'static str, Case); 26] = [
        ("a_plugin_says_which_plugin_it_is", says_which_plugin_it_is),
        ("a_plugin_says_what_loads_it", says_what_loads_it),
        (
            "the_plugin_is_told_the_render_mode",
            the_plugin_is_told_the_render_mode,
        ),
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
        (
            "deactivate_hands_the_plugin_back",
            deactivate_hands_the_plugin_back,
        ),
        (
            "the_next_activation_reads_latency_and_tail_again",
            the_next_activation_reads_latency_and_tail_again,
        ),
        (
            "a_processor_of_another_plugin_is_handed_back",
            a_processor_of_another_plugin_is_handed_back,
        ),
        (
            "a_processor_of_the_other_format_is_handed_back",
            a_processor_of_the_other_format_is_handed_back,
        ),
        (
            "loading_and_activating_makes_no_view",
            loading_and_activating_makes_no_view,
        ),
        (
            "close_ends_deactivated_then_terminated",
            close_ends_deactivated_then_terminated,
        ),
        (
            "a_layout_is_asked_of_the_plugin_and_granted",
            a_layout_is_asked_of_the_plugin_and_granted,
        ),
        (
            "a_layout_that_asks_for_nothing_asks_nothing",
            a_layout_that_asks_for_nothing_asks_nothing,
        ),
        (
            "a_port_without_names_has_the_ones_the_layout_gives",
            a_port_without_names_has_the_ones_the_layout_gives,
        ),
        (
            "a_name_for_one_port_lets_the_others_change",
            a_name_for_one_port_lets_the_others_change,
        ),
        (
            "a_refused_layout_returns_the_plugin",
            a_refused_layout_returns_the_plugin,
        ),
        (
            "a_layout_answered_yes_and_not_granted_is_refused",
            a_layout_answered_yes_and_not_granted_is_refused,
        ),
        (
            "a_layout_no_port_carries_is_an_error",
            a_layout_no_port_carries_is_an_error,
        ),
    ];
    let only: Vec<(&'static str, Case)> = match format {
        // CLAP's layout extension is optional; VST 3's call is not.
        Format::Clap => vec![
            ("a_plugin_with_a_blank_id_is_refused", refuses_a_blank_id),
            (
                "a_plugin_that_gives_itself_another_id_has_the_one_that_loads_it",
                has_the_id_that_loads_it,
            ),
            (
                "a_plugin_that_is_not_created_is_named_in_the_error",
                names_a_plugin_not_created,
            ),
            (
                "a_blank_vendor_or_version_is_none",
                a_blank_vendor_or_version_is_none,
            ),
            (
                "a_fixed_layout_is_unsupported",
                a_fixed_layout_is_unsupported,
            ),
            (
                "a_ready_made_configuration_grants_a_layout",
                a_ready_made_configuration_grants_a_layout,
            ),
            (
                "a_layout_no_configuration_fits_is_refused",
                a_layout_no_configuration_fits_is_refused,
            ),
            (
                "a_configuration_selected_and_not_applied_is_refused",
                a_configuration_selected_and_not_applied_is_refused,
            ),
            (
                "a_refused_configuration_returns_the_plugin",
                a_refused_configuration_returns_the_plugin,
            ),
            (
                "configurable_ports_come_before_configurations",
                configurable_ports_come_before_configurations,
            ),
            (
                "a_plugin_that_switches_no_port_keeps_them_on",
                a_plugin_that_switches_no_port_keeps_them_on,
            ),
            // Only CLAP has a render mode a plugin may refuse, and says per port which takes 64-bit audio.
            (
                "a_hard_realtime_plugin_is_not_activated_offline",
                a_hard_realtime_plugin_is_not_activated_offline,
            ),
            (
                "a_refused_offline_mode_hands_the_plugin_back",
                a_refused_offline_mode_hands_the_plugin_back,
            ),
            (
                "f64_is_asked_of_active_ports_only",
                f64_is_asked_of_active_ports_only,
            ),
            (
                "close_answers_what_the_plugin_logged_as_it_ended",
                close_answers_what_the_plugin_logged_as_it_ended,
            ),
        ],
        // VST 3 has event buses a host switches on and a `setActive(false)` a plugin may refuse; CLAP has neither.
        Format::Vst3 => vec![
            ("event_buses_are_switched_on", event_buses_are_switched_on),
            (
                "an_empty_arrangement_is_offered_as_it_is",
                an_empty_arrangement_is_offered_as_it_is,
            ),
            (
                "a_refused_deactivation_is_reported",
                a_refused_deactivation_is_reported,
            ),
            (
                "a_refused_deactivation_is_reported_by_close",
                a_refused_deactivation_is_reported_by_close,
            ),
        ],
        // Apple's interface has no event bus to switch and no deactivation a unit refuses.
        Format::Au => vec![],
    };
    // An Audio Unit declines 64-bit samples always, which `process` has a case of.
    common
        .into_iter()
        .chain(only)
        .filter(|(name, _)| {
            format != Format::Au || *name != "f64_is_a_width_the_plugin_may_decline"
        })
        .collect()
}

const RATE: f64 = 44_100.0;
const BLOCK: u32 = 256;

/// The id is the one the plugin was loaded by, and the name, vendor and version are the plugin's own, before and
/// after an activation.
fn says_which_plugin_it_is(context: &CaseContext<'_>) {
    let id = spec::plugin_id(context.format);
    let name = "Tutti Shared";
    // As the test plugin declares them in each format. An Audio Unit's vendor is the text before the colon of the
    // name it is registered under, and its version, 1, is the low byte of its four.
    let (vendor, version) = match context.format {
        Format::Clap => ("tutti", "1.0"),
        Format::Vst3 => ("tutti", "1.0.0"),
        Format::Au => ("Tutti", "0.0.1"),
    };
    let maker = (Some(vendor), Some(version));
    let plugin = load(context);
    assert_eq!((plugin.plugin_id(), plugin.name()), (id.clone(), name));
    assert_eq!((plugin.vendor(), plugin.version()), maker);
    let (controller, processor) = plugin
        .activate::<f32>(crate::process::setup(crate::process::layout(
            context, false,
        )))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    assert_eq!(
        (controller.plugin_id(), controller.name()),
        (id.clone(), name)
    );
    assert_eq!((controller.vendor(), controller.version()), maker);
    let plugin = deactivate(controller, processor);
    assert_eq!((plugin.plugin_id(), plugin.name()), (id, name));
    assert_eq!((plugin.vendor(), plugin.version()), maker);
    close(plugin);
}

/// A vendor or a version that is blank is one the plugin does not give.
fn a_blank_vendor_or_version_is_none(context: &CaseContext<'_>) {
    let path = context.plugin_files.dir().join("blank-maker.clap");
    std::fs::copy(context.plugin_files.file(context.format), &path)
        .expect("a copy of the test plugin");
    let plugin = try_load(context, &path, &spec::plugin_id(context.format), None)
        .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
    assert_eq!((plugin.vendor(), plugin.version()), (None, None));
    close(plugin);
}

/// A plugin that gives itself a blank id once it is made is refused when it is loaded.
fn refuses_a_blank_id(context: &CaseContext<'_>) {
    let path = context.plugin_files.dir().join("blank-id.clap");
    std::fs::copy(context.plugin_files.file(context.format), &path)
        .expect("a copy of the test plugin");
    let error = try_load(context, &path, &spec::plugin_id(context.format), None)
        .expect_err("the plugin has no usable id");
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
}

/// A plugin has the id its factory creates it by, also where it gives itself another once it is made, so that its
/// source loads it again.
fn has_the_id_that_loads_it(context: &CaseContext<'_>) {
    let path = context.plugin_files.dir().join("other-id.clap");
    std::fs::copy(context.plugin_files.file(context.format), &path)
        .expect("a copy of the test plugin");
    let id = spec::plugin_id(context.format);
    let mut source = PluginSource::new(&path);
    for _ in 0..2 {
        let host = Host::new("contract", "1");
        let plugin = Plugin::load_source(context.hosting, context.main, source, host, None)
            .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
        assert_eq!(plugin.plugin_id(), id);
        source = plugin.source().clone();
        assert_eq!(source, PluginSource::new(&path).with_id(id.clone()));
        let (controller, processor) = activate(plugin, setup(context));
        assert_eq!(controller.plugin_id(), id);
        close(deactivate(controller, processor));
    }
}

/// The error of a load by the path alone names the plugin of the file that was tried, once.
fn names_a_plugin_not_created(context: &CaseContext<'_>) {
    let path = context.plugin_files.dir().join("not-created.clap");
    std::fs::copy(context.plugin_files.file(context.format), &path)
        .expect("a copy of the test plugin");
    let id = spec::plugin_id(context.format);
    let file = PluginSource::new(&path);
    for source in [file.clone(), file.with_id(id.clone())] {
        let host = Host::new("contract", "1");
        let error = Plugin::load_source(context.hosting, context.main, source, host, None)
            .expect_err("the factory creates nothing");
        let ending = format!("could not be created (plugin {id} in {})", path.display());
        assert!(error.reason().ends_with(&ending), "{error}");
    }
}

/// A source is the path the load was given with the id of the plugin in it, also where the load was given the path
/// alone, and an Audio Unit's is its id. It stays through a refused activation, an activation and a deactivation, and
/// loads the same plugin again.
fn says_what_loads_it(context: &CaseContext<'_>) {
    let id = spec::plugin_id(context.format);
    let file = context.plugin_files.file(context.format);
    let (asked, expected) = match context.format {
        Format::Au => (
            PluginSource::from(id.clone()),
            PluginSource::from(id.clone()),
        ),
        _ => (
            PluginSource::new(file),
            PluginSource::new(file).with_id(id.clone()),
        ),
    };
    let load = |source| {
        let host = Host::new("contract", "1");
        Plugin::load_source(context.hosting, context.main, source, host, None)
            .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"))
    };
    let plugin = load(asked);
    assert_eq!(plugin.source(), &expected, "loaded");

    // A layout of no ports does not fit a plugin with ports.
    let misfit = setup_with(
        Layout::default_for(&Ports::default()),
        SampleRate::HZ_44100,
        BLOCK,
    );
    let Err(refused) = plugin.activate::<f32>(misfit) else {
        panic!("a layout of no ports activated the plugin")
    };
    let plugin = refused.into_inner();
    assert_eq!(plugin.source(), &expected, "given back");

    let (controller, processor) = activate(plugin, setup(context));
    assert_eq!(controller.source(), &expected, "active");
    let plugin = deactivate(controller, processor);
    assert_eq!(plugin.source(), &expected, "deactivated");

    let again = load(plugin.source().clone());
    assert_eq!(again.plugin_id(), id);
    close(again);
    close(plugin);
}

fn setup_with(layout: Layout, rate: SampleRate, block: u32) -> Setup {
    let block = MaxBlock::new(Samples::new(block as usize)).expect("a block");
    Setup::new(rate, block, layout)
}

/// The setup the cases use: 44.1 kHz, blocks of up to 256 frames and the layout a plugin has by default.
fn setup(context: &CaseContext<'_>) -> Setup {
    setup_with(
        spec::default_layout(context.format),
        SampleRate::HZ_44100,
        BLOCK,
    )
}

fn activate(plugin: Plugin, setup: Setup) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup)
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

/// The activation of the test plugin with the setup the cases use.
fn activated(context: &CaseContext<'_>) -> (Controller, Processor<f32>) {
    activate(load(context), setup(context))
}

fn end<F: Float>(controller: Controller, processor: Processor<F>) {
    let closed = controller
        .close(processor)
        .unwrap_or_else(|e| panic!("the test plugin does not close: {e:?}"));
    assert!(closed.stop_error.is_none(), "{:?}", closed.stop_error);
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

/// The activation says the ports the plugin declares and the layout it was given, which are the test plugin's.
fn activation_reads_the_ports_back(context: &CaseContext<'_>) {
    let (controller, processor) = activated(context);
    let activation = controller.activation();
    assert_eq!(activation.ports(), &spec::ports(context.format));
    assert_eq!(activation.layout(), &spec::default_layout(context.format));
    end(controller, processor);
}

/// The plugin is told the rate and the largest block, and the smallest block is 1.
fn activation_tells_the_plugin_the_setup(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let told = records(&saved, &[Kind::MinBlock, Kind::Setup, Kind::Activate]);
    assert_eq!(told, spec::setup_records(context.format, BLOCK, RATE));
    end(controller, processor);
}

/// Every audio port is told whether it is on, in the order the layout lists them, inputs first.
fn activation_switches_the_audio_ports(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    assert_eq!(
        port_records(&saved),
        spec::default_port_records(context.format)
    );
    end(controller, processor);
}

/// A layout can leave ports off: each is switched off, and the activation's layout is the one asked.
fn a_layout_can_leave_ports_off(context: &CaseContext<'_>) {
    let mut plugin = load(context);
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

/// CLAP: a plugin that refuses every switch of a port is activated with its ports on, as they were made, and a layout
/// that leaves one off is refused by name.
fn a_plugin_that_switches_no_port_keeps_them_on(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, spec::trigger::REFUSE_PORTS);
    let ports = plugin.ports().expect("ports");
    let off =
        Layout::new(&ports, vec![None, Some(ChannelMap::MONO)], vec![None]).expect("a layout");
    let failed = plugin
        .activate::<f32>(setup_with(off, SampleRate::HZ_48000, BLOCK))
        .expect_err("a port that cannot be switched off");
    let (plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.to_string().contains("input port 0"), "{error}");
    let (controller, processor) = activate(plugin, setup(context));
    assert_eq!(
        controller.activation().layout(),
        &spec::default_layout(context.format)
    );
    end(controller, processor);
}

/// A layout made for other ports than the plugin's is `InvalidInput` at the call, the plugin comes back as it was, and
/// it was told nothing.
fn a_layout_that_does_not_fit_is_invalid_input(context: &CaseContext<'_>) {
    let plugin = load(context);
    let mut one = spec::ports(context.format);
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

/// The latency and the tail are what the plugin says when it is activated.
fn latency_and_tail_come_from_the_plugin(context: &CaseContext<'_>) {
    assert_eq!(
        reported(context, 0),
        (
            Latency::ZERO,
            Tail::Finite(Samples::new(spec::DEFAULT_TAIL))
        )
    );
    assert_eq!(
        reported(context, spec::script::DELAY | spec::script::INFINITE_TAIL),
        (latency(), Tail::Unbounded)
    );
    assert_eq!(
        reported(context, spec::script::PAST_CAP_TAIL),
        (
            Latency::ZERO,
            Tail::Finite(Samples::new(spec::PAST_CAP_TAIL))
        )
    );
}

fn latency() -> Latency {
    Latency::new(Samples::new(spec::LATENCY as usize)).expect("a latency")
}

/// What an activation reports of a test plugin scripted with `word` before it was activated.
fn reported(context: &CaseContext<'_>, word: u32) -> (Latency, Tail) {
    let mut plugin = load(context);
    configure(&mut plugin, word);
    let (controller, processor) = activate(plugin, setup(context));
    let found = (
        controller.activation().latency(),
        controller.activation().tail(),
    );
    end(controller, processor);
    found
}

/// A plugin that refuses to activate is handed back, inactive, with a `Refused` that says what the layer was doing;
/// once it takes the activation, the same plugin activates.
fn a_refused_activation_returns_the_plugin(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::REFUSE_ACTIVATE);
    let (mut plugin, error) = refused(plugin.activate::<f32>(setup(context)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(error.reason(), "activate: the plugin was not activated");
    assert!(
        std::error::Error::source(&error).is_some(),
        "the binding's error is the cause"
    );
    configure(&mut plugin, 0);
    let (controller, processor) = activate(plugin, setup(context));
    end(controller, processor);
}

/// Every activation says whether it processes under realtime pressure, so a mode does not outlive its activation.
fn the_plugin_is_told_the_render_mode(context: &CaseContext<'_>) {
    let mut offline = setup(context);
    offline.mode = ProcessMode::Offline;
    let (controller, processor) = activate(load(context), offline);
    let plugin = deactivate(controller, processor);
    let (mut controller, processor) = activate(plugin, setup(context));
    let modes: Vec<f64> = controller_transcripts(&mut controller)[0]
        .of(Kind::RenderMode)
        .map(|r| r.value)
        .collect();
    assert_eq!(modes, [1.0, 0.0]);
    end(controller, processor);
}

/// A plugin that refuses the mode is not activated, and takes the other one.
fn a_refused_offline_mode_hands_the_plugin_back(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::REFUSE_OFFLINE);
    let mut offline = setup(context);
    offline.mode = ProcessMode::Offline;
    let failed = plugin
        .activate::<f32>(offline)
        .expect_err("the plugin refuses the offline mode");
    let (mut plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(saved.of(Kind::Activate).count(), 0);
    let (controller, processor) = activate(plugin, setup(context));
    end(controller, processor);
}

/// A plugin that says it has to process in real time is not told to render offline: the activation is refused and the
/// plugin handed back, to be activated in real time.
fn a_hard_realtime_plugin_is_not_activated_offline(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, crate::spec::trigger::HARD_REALTIME);
    let mut offline = setup(context);
    offline.mode = ProcessMode::Offline;
    let failed = plugin
        .activate::<f32>(offline)
        .expect_err("the plugin must be processed in real time");
    let (mut plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(saved.of(Kind::RenderMode).count(), 0);
    assert_eq!(saved.of(Kind::Activate).count(), 0);
    let (controller, processor) = activate(plugin, setup(context));
    end(controller, processor);
}

/// A CLAP port says whether it takes `f64` (32-bit is required, 64-bit optional). An active port that does not refuses
/// the activation; one the layout leaves off is not asked.
fn f64_is_asked_of_active_ports_only(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::AUX_NO_F64);
    let failed = plugin
        .activate::<f64>(setup(context))
        .expect_err("the active aux input does not take f64");
    let (mut plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        saved.of(Kind::Activate).count(),
        0,
        "the plugin was not activated"
    );
    let aux_off = Layout::new(
        &spec::ports(context.format),
        vec![Some(ChannelMap::STEREO), None],
        vec![Some(ChannelMap::STEREO)],
    )
    .expect("one entry per audio port");
    let mut setup = setup(context);
    setup.layout = aux_off;
    let (controller, processor) = plugin
        .activate::<f64>(setup)
        .unwrap_or_else(|e| panic!("the aux input is off: {e:?}"));
    end(controller, processor);
}

/// A plugin that does not take 64-bit samples is `Unsupported` for them and is handed back; one that does is activated
/// for them, and the same plugin takes `f32`.
fn f64_is_a_width_the_plugin_may_decline(context: &CaseContext<'_>) {
    let (controller, processor) = load(context)
        .activate::<f64>(setup(context))
        .unwrap_or_else(|e| panic!("f64: {e:?}"));
    end(controller, processor);
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::NO_F64);
    let failed = plugin
        .activate::<f64>(setup(context))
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
    let (controller, processor) = activate(plugin, setup(context));
    end(controller, processor);
}

/// A plugin that changes its latency or tail while active is reported as it was read at activation.
fn latency_and_tail_are_those_read_at_activation(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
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
fn each_activation_tells_the_plugin_its_own_setup(context: &CaseContext<'_>) {
    let wider = setup_with(
        spec::default_layout(context.format),
        SampleRate::HZ_96000,
        1024,
    );
    let (mut controller, processor) = activate(load(context), wider);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let told = records(&saved, &[Kind::MinBlock, Kind::Setup, Kind::Activate]);
    assert_eq!(told, spec::setup_records(context.format, 1024, 96_000.0));
    end(controller, processor);
}

/// Every event bus is switched on, in then out; an audio bus's switch is no event bus's.
fn event_buses_are_switched_on(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let seen: Vec<(u32, f64)> = saved
        .of(Kind::EventBusActive)
        .map(|r| (r.id, r.value))
        .collect();
    assert_eq!(seen, [(0, 1.0), (65536, 1.0)]);
    end(controller, processor);
}

/// Deactivating gives the plugin back; it was told so, and it activates again.
fn deactivate_hands_the_plugin_back(context: &CaseContext<'_>) {
    let (controller, processor) = activated(context);
    let mut plugin = deactivate(controller, processor);
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(saved.of(Kind::Deactivate).count(), 1);
    let (controller, processor) = activate(plugin, setup(context));
    assert_eq!(
        controller.activation().layout(),
        &spec::default_layout(context.format)
    );
    end(controller, processor);
}

/// A plugin whose latency or tail changed is reported with them by the activation after a deactivation, which is how a
/// host restarts it.
fn the_next_activation_reads_latency_and_tail_again(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    configure_controller(
        &mut controller,
        spec::script::DELAY | spec::script::INFINITE_TAIL,
    );
    let plugin = deactivate(controller, processor);
    let (controller, processor) = activate(plugin, setup(context));
    assert_eq!(
        (
            controller.activation().latency(),
            controller.activation().tail()
        ),
        (latency(), Tail::Unbounded)
    );
    end(controller, processor);
}

/// A processor of another plugin is `InvalidInput` for each call that takes one, and both come back as they were: the
/// plugin is still active and each ends with its own.
fn a_processor_of_another_plugin_is_handed_back(context: &CaseContext<'_>) {
    let (a, pa) = activated(context);
    let (b, pb) = activated(context);
    let failed = a.deactivate(pb).expect_err("another plugin's processor");
    assert_eq!(failed.error().kind(), ErrorKind::InvalidInput);
    assert_eq!(
        failed.error().reason(),
        "deactivate: the processor belongs to another plugin"
    );
    let (a, pb) = failed.into_inner();
    let failed = a.close(pb).expect_err("another plugin's processor");
    assert_eq!(
        failed.error().reason(),
        "close: the processor belongs to another plugin"
    );
    let (a, pb) = failed.into_inner();
    end(a, pa);
    end(b, pb);
}

/// The plugins of the two formats have ids of their own, so a processor of the other format is handed back too.
fn a_processor_of_the_other_format_is_handed_back(context: &CaseContext<'_>) {
    for &format in Format::ALL
        .iter()
        .filter(|&&format| format != context.format)
    {
        let (a, pa) = activated(context);
        let (b, pb) = activated(&CaseContext { format, ..*context });
        let failed = a.close(pb).expect_err("another plugin's processor");
        assert_eq!(failed.error().kind(), ErrorKind::InvalidInput);
        let (a, pb) = failed.into_inner();
        end(a, pa);
        end(b, pb);
    }
}

/// A VST 3 view is for many plugins their whole interface: neither a load nor an activation makes one.
fn loading_and_activating_makes_no_view(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    for saved in controller_transcripts(&mut controller) {
        let views = saved
            .records
            .iter()
            .filter(|r| r.kind == Kind::EditorCreate);
        assert_eq!(views.count(), 0, "object {}", saved.serial);
    }
    end(controller, processor);
}

/// A plugin that ends is deactivated and then terminated, as another plugin of the same library sees: processing never
/// started, so nothing stops it.
fn close_ends_deactivated_then_terminated(context: &CaseContext<'_>) {
    let mut test_plugin = load(context);
    let (mut controller, processor) = activated(context);
    let serials: Vec<u32> = controller_transcripts(&mut controller)
        .iter()
        .map(|saved| saved.serial)
        .collect();
    end(controller, processor);
    let saved = transcripts(&mut test_plugin).swap_remove(0);
    let expected = spec::closing_records(context.format);
    for (serial, ended) in serials.iter().zip(expected) {
        assert_eq!(saved.farewell(*serial), Some(&ended[..]), "object {serial}");
    }
    // One object ended before the other, in the order the binding ends them.
    let order: Vec<Option<usize>> = serials
        .iter()
        .map(|serial| saved.farewells.iter().position(|f| f.serial == *serial))
        .collect();
    assert!(order.is_sorted(), "{:?}", saved.farewells);
    close(test_plugin);
}

/// A plugin that refuses `setActive(false)` is deactivated all the same and handed back, with the refusal beside it.
fn a_refused_deactivation_is_reported(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    configure_controller(&mut controller, spec::script::REFUSE_DEACTIVATE);
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_refused_deactivation(deactivated.stop_error.as_ref());
    let mut plugin = deactivated.plugin;
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(saved.of(Kind::Deactivate).count(), 1, "the plugin was told");
    close(plugin);
}

/// Closing an active plugin that refuses `setActive(false)` closes it, and answers the refusal.
fn a_refused_deactivation_is_reported_by_close(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    configure_controller(&mut controller, spec::script::REFUSE_DEACTIVATE);
    let closed = controller
        .close(processor)
        .unwrap_or_else(|e| panic!("close: {e:?}"));
    assert_refused_deactivation(closed.stop_error.as_ref());
}

fn assert_refused_deactivation(refused: Option<&tutti_plugin_types::Error>) {
    let refused = refused.expect("the refusal is answered");
    let text = chain(refused);
    assert!(text.contains("setActive(false)"), "{text}");
}

/// What a CLAP plugin logs while it is destroyed is in what closing it answers, whether it was active or not.
fn close_answers_what_the_plugin_logged_as_it_ended(context: &CaseContext<'_>) {
    use tutti_plugin_host::LogSeverity;
    let assert_logged = |closed: tutti_plugin_host::Closed| {
        let logged: Vec<(LogSeverity, &str)> = closed
            .plugin_logs
            .iter()
            .map(|log| (log.severity, log.text.as_str()))
            .collect();
        assert_eq!(logged, [(LogSeverity::Warning, spec::LAST_MESSAGE)]);
        assert_eq!(closed.plugin_logs_lost, tutti_units::Losses::ZERO);
    };
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::LOG_AT_DESTROY);
    assert_logged(plugin.close().unwrap_or_else(|e| panic!("close: {e:?}")));
    let (mut controller, processor) = activated(context);
    configure_controller(&mut controller, spec::script::LOG_AT_DESTROY);
    assert_logged(
        controller
            .close(processor)
            .unwrap_or_else(|e| panic!("close: {e:?}")),
    );
}

/// The default layout with both main ports mono.
fn mono(context: &CaseContext<'_>) -> Layout {
    let ports = spec::ports(context.format);
    let default = spec::default_layout(context.format);
    Layout::new(
        &ports,
        vec![Some(ChannelMap::MONO), default.inputs()[1]],
        vec![Some(ChannelMap::MONO)],
    )
    .expect("one entry per audio port")
}

fn mono_setup(context: &CaseContext<'_>) -> Setup {
    setup_with(mono(context), SampleRate::HZ_44100, BLOCK)
}

fn asked(saved: &Saved) -> Vec<(u32, f64)> {
    saved.of(Kind::Layout).map(|r| (r.id, r.value)).collect()
}

/// Channels the plugin does not declare are asked of it, read back and reported: the activation's ports and layout are
/// the ones granted. A later activation asks for what it wants again.
fn a_layout_is_asked_of_the_plugin_and_granted(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(load(context), mono_setup(context));
    let mut granted = spec::ports(context.format);
    granted.audio_inputs[0].channels = ChannelMap::MONO;
    granted.audio_outputs[0].channels = ChannelMap::MONO;
    assert_eq!(controller.activation().ports(), &granted);
    assert_eq!(controller.activation().layout(), &mono(context));
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    assert_eq!(asked(&saved), spec::layout_records(context.format));
    let plugin = deactivate(controller, processor);
    let (controller, processor) = activate(plugin, setup(context));
    assert_eq!(
        controller.activation().ports(),
        &spec::ports(context.format)
    );
    end(controller, processor);
}

/// A layout that names only what the plugin declares asks it nothing.
fn a_layout_that_asks_for_nothing_asks_nothing(context: &CaseContext<'_>) {
    let (mut controller, processor) = activated(context);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    assert_eq!(asked(&saved), []);
    end(controller, processor);
}

/// A plugin that says no is handed back with `Refused`, not activated; the same plugin activates mono once it takes it.
fn a_refused_layout_returns_the_plugin(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::REFUSE_LAYOUT);
    let (mut plugin, error) = refused(plugin.activate::<f32>(mono_setup(context)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    assert_eq!(plugin.ports().expect("ports"), spec::ports(context.format));
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        saved.of(Kind::Activate).count(),
        0,
        "the plugin was not activated"
    );
    configure(&mut plugin, 0);
    let (controller, processor) = activate(plugin, mono_setup(context));
    end(controller, processor);
}

/// A plugin that says yes and keeps its channels is found out by reading them back.
fn a_layout_answered_yes_and_not_granted_is_refused(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::IGNORE_LAYOUT);
    let (mut plugin, error) = refused(plugin.activate::<f32>(mono_setup(context)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(
        error
            .reason()
            .starts_with("activate: audio input port 0 is asked for"),
        "{error}"
    );
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        asked(&saved),
        spec::layout_records(context.format),
        "it was asked"
    );
    assert_eq!(
        saved.of(Kind::Activate).count(),
        0,
        "the plugin was not activated"
    );
    close(plugin);
}

const AUX: usize = 1;

/// The aux input as left, right and centre.
fn front() -> ChannelMap {
    let front = [
        Speaker::FrontLeft,
        Speaker::FrontRight,
        Speaker::FrontCenter,
    ];
    ChannelMap::Speakers(SpeakerArrangement::new(front).expect("each speaker once"))
}

/// The ports of the test plugin while its aux input has three channels, as they are once the layout has named those
/// [`front`]: an Audio Unit's bus takes the names, and the other formats' port stays without.
fn with_odd_aux(context: &CaseContext<'_>, mut ports: Ports) -> Ports {
    ports.audio_inputs[AUX].channels = match context.format {
        Format::Au => front(),
        Format::Clap | Format::Vst3 => spec::odd_aux(),
    };
    ports
}

/// An aux input of three channels the plugin has no names for has the names the layout gives it. The plugin is asked:
/// a CLAP plugin agrees, refuses or has no way to be asked, a VST 3 plugin refuses, and an Audio Unit's bus agrees. A
/// name of another number of channels is refused with the plugin.
fn a_port_without_names_has_the_ones_the_layout_gives(context: &CaseContext<'_>) {
    let named = spec::default_layout(context.format)
        .with(Direction::Input, AUX, Some(front()))
        .expect("the aux input");
    let setup = |layout| setup_with(layout, SampleRate::HZ_44100, BLOCK);
    for answer in [0, spec::script::REFUSE_LAYOUT, spec::script::FIXED_LAYOUT] {
        let mut plugin = load(context);
        configure(&mut plugin, spec::script::ODD_AUX | answer);
        assert_eq!(
            plugin.ports().expect("ports").audio_inputs[AUX].channels,
            spec::odd_aux()
        );
        let (mut controller, processor) = activate(plugin, setup(named.clone()));
        assert_eq!(controller.activation().layout(), &named, "{answer}");
        assert_eq!(
            controller.activation().ports(),
            &with_odd_aux(context, spec::ports(context.format)),
            "{answer}"
        );
        if context.format == Format::Clap && answer == 0 {
            let saved = controller_transcripts(&mut controller).swap_remove(0);
            assert_eq!(asked(&saved), [(1, 3.0)], "the plugin is asked");
        }
        end(controller, processor);
    }

    let mut plugin = load(context);
    configure(
        &mut plugin,
        spec::script::ODD_AUX | spec::script::REFUSE_LAYOUT,
    );
    let two = named
        .with(Direction::Input, AUX, Some(ChannelMap::STEREO))
        .expect("the aux input");
    let (plugin, error) = refused(plugin.activate::<f32>(setup(two)));
    assert!(error.reason().starts_with("activate: "), "{error}");
    close(plugin);
}

/// A name for the aux input does not keep the main ports from becoming mono, where the plugin refuses the two
/// together: a VST 3 plugin that takes no other arrangement for its aux bus, and a CLAP plugin none of whose
/// configurations has the name.
fn a_name_for_one_port_lets_the_others_change(context: &CaseContext<'_>) {
    let named = mono(context)
        .with(Direction::Input, AUX, Some(front()))
        .expect("the aux input");
    let mut granted = with_odd_aux(context, spec::ports(context.format));
    granted.audio_inputs[0].channels = ChannelMap::MONO;
    granted.audio_outputs[0].channels = ChannelMap::MONO;
    let mut plain = load(context);
    configure(&mut plain, spec::script::ODD_AUX);
    let mut plugins = vec![plain];
    if context.format == Format::Clap {
        plugins.push(load_with_configurations(
            context,
            spec::script::ODD_AUX,
            spec::trigger::PORT_CONFIGS,
        ));
    }
    for plugin in plugins {
        let setup = setup_with(named.clone(), SampleRate::HZ_44100, BLOCK);
        let (controller, processor) = activate(plugin, setup);
        assert_eq!(controller.activation().ports(), &granted);
        assert_eq!(controller.activation().layout(), &named);
        end(controller, processor);
    }
}

/// Three discrete channels on a main port: what each format makes of channels its ports do not carry.
fn a_layout_no_port_carries_is_an_error(context: &CaseContext<'_>) {
    let ports = spec::ports(context.format);
    let default = spec::default_layout(context.format);
    let layout = Layout::new(
        &ports,
        default.inputs().to_vec(),
        vec![Some(ChannelMap::Discrete(ChannelCount::from(3)))],
    )
    .expect("one entry per audio port");
    let setup = setup_with(layout, SampleRate::HZ_44100, BLOCK);
    let (plugin, error) = refused(load(context).activate::<f32>(setup));
    assert_eq!(
        error.kind(),
        spec::discrete_error(context.format),
        "{error}"
    );
    assert!(error.reason().starts_with("activate: "), "{error}");
    close(plugin);
}

/// Without the extension a CLAP plugin's channels cannot be changed; what it declares still activates.
fn a_fixed_layout_is_unsupported(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::FIXED_LAYOUT);
    let (plugin, error) = refused(plugin.activate::<f32>(mono_setup(context)));
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    let (controller, processor) = activate(plugin, setup(context));
    end(controller, processor);
}

/// The plugin as one that offers its layouts as ready-made configurations alone, with the script `word` besides.
fn load_with_configurations(context: &CaseContext<'_>, word: u32, trigger: u8) -> Plugin {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, spec::script::FIXED_LAYOUT | word, trigger);
    plugin
}

/// Without `configurable-audio-ports` a configuration is selected, with each port's details and without them, and a
/// later activation selects the one it needs.
fn a_ready_made_configuration_grants_a_layout(context: &CaseContext<'_>) {
    for trigger in [
        spec::trigger::PORT_CONFIGS,
        spec::trigger::PORT_CONFIGS_WITHOUT_INFO,
    ] {
        let plugin = load_with_configurations(context, 0, trigger);
        let (mut controller, processor) = activate(plugin, mono_setup(context));
        let mut granted = spec::ports(context.format);
        granted.audio_inputs[0].channels = ChannelMap::MONO;
        granted.audio_outputs[0].channels = ChannelMap::MONO;
        assert_eq!(controller.activation().ports(), &granted, "{trigger}");
        assert_eq!(
            controller.activation().layout(),
            &mono(context),
            "{trigger}"
        );
        let saved = controller_transcripts(&mut controller).swap_remove(0);
        assert_eq!(
            asked(&saved),
            spec::layout_records(context.format),
            "{trigger}"
        );

        let plugin = deactivate(controller, processor);
        let (mut controller, processor) = activate(plugin, setup(context));
        assert_eq!(
            controller.activation().ports(),
            &spec::ports(context.format)
        );
        let saved = controller_transcripts(&mut controller).swap_remove(0);
        let mut both = spec::layout_records(context.format);
        both.extend(spec::stereo_records());
        assert_eq!(asked(&saved), both, "{trigger}");
        end(controller, processor);
    }
}

/// A layout that no configuration has is `Refused` with nothing selected: an aux input of other channels, which the
/// details of each port tell, and main ports that differ from each other.
fn a_layout_no_configuration_fits_is_refused(context: &CaseContext<'_>) {
    let ports = spec::ports(context.format);
    let default = spec::default_layout(context.format);
    let stereo_aux = Layout::new(
        &ports,
        vec![Some(ChannelMap::MONO), Some(ChannelMap::STEREO)],
        vec![Some(ChannelMap::MONO)],
    )
    .expect("one entry per audio port");
    let mono_in = Layout::new(
        &ports,
        vec![Some(ChannelMap::MONO), default.inputs()[1]],
        default.outputs().to_vec(),
    )
    .expect("one entry per audio port");
    for (trigger, layout) in [
        (spec::trigger::PORT_CONFIGS, stereo_aux),
        (spec::trigger::PORT_CONFIGS, mono_in.clone()),
        (spec::trigger::PORT_CONFIGS_WITHOUT_INFO, mono_in),
    ] {
        let plugin = load_with_configurations(context, 0, trigger);
        let asked_for = setup_with(layout, SampleRate::HZ_44100, BLOCK);
        let (mut plugin, error) = refused(plugin.activate::<f32>(asked_for));
        assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
        assert_eq!(
            error.reason(),
            "activate: no port configuration of the plugin fits the layout"
        );
        let saved = transcripts(&mut plugin).swap_remove(0);
        assert_eq!(asked(&saved), [], "nothing was selected");
        assert_eq!(saved.of(Kind::Activate).count(), 0, "not activated");
        let (controller, processor) = activate(plugin, setup(context));
        end(controller, processor);
    }
}

/// A plugin that says yes to a selection and keeps its channels is found out by reading them back.
fn a_configuration_selected_and_not_applied_is_refused(context: &CaseContext<'_>) {
    let plugin = load_with_configurations(
        context,
        spec::script::IGNORE_LAYOUT,
        spec::trigger::PORT_CONFIGS,
    );
    let (mut plugin, error) = refused(plugin.activate::<f32>(mono_setup(context)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(
        error
            .reason()
            .starts_with("activate: audio input port 0 is asked for"),
        "{error}"
    );
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(
        asked(&saved),
        spec::layout_records(context.format),
        "it was selected"
    );
    assert_eq!(saved.of(Kind::Activate).count(), 0, "not activated");
    close(plugin);
}

/// A plugin that refuses the selection is handed back with `Refused`, not activated.
fn a_refused_configuration_returns_the_plugin(context: &CaseContext<'_>) {
    let plugin = load_with_configurations(
        context,
        spec::script::REFUSE_LAYOUT,
        spec::trigger::PORT_CONFIGS,
    );
    let (mut plugin, error) = refused(plugin.activate::<f32>(mono_setup(context)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(error.reason(), "activate: the layout could not be applied");
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(saved.of(Kind::Activate).count(), 0, "not activated");
    close(plugin);
}

/// A plugin with both ways is asked through `configurable-audio-ports`, and its declining selects no configuration.
fn configurable_ports_come_before_configurations(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(
        &mut plugin,
        spec::script::REFUSE_LAYOUT,
        spec::trigger::PORT_CONFIGS,
    );
    let (mut plugin, error) = refused(plugin.activate::<f32>(mono_setup(context)));
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(error.reason(), "activate: the plugin declines the layout");
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(asked(&saved), [], "nothing was selected");
    close(plugin);
}

/// A bus with no channels, whose current arrangement is empty, is offered that empty arrangement when a layout asks
/// another bus for other channels, as the SDK's hosting code does: nothing is filled in.
fn an_empty_arrangement_is_offered_as_it_is(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::EMPTY_AUX);
    let ports = plugin.ports().expect("ports");
    assert_eq!(
        ports.audio_inputs[1].channels.channels(),
        ChannelCount::EMPTY
    );
    let (mut controller, processor) = activate(plugin, mono_setup(context));
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    assert_eq!(asked(&saved), spec::empty_aux_records());
    end(controller, processor);
}
