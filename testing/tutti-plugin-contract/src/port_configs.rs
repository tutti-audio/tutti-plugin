//! A plugin's ready-made port configurations (`ext/audio-ports-config.h`): what `port_configs` lists, what selecting one
//! changes and what `current_port_config` says of it.

use tutti_buffers::ChannelMap;
use tutti_plugin_types::{Direction, ErrorKind, Layout, PortConfigId};
use tutti_shared_plugin::transcript::Kind;

use crate::cases::{
    Case, CaseContext, close, controller_transcripts, deactivate, load, transcripts, trigger_plugin,
};
use crate::hosting::Plugin;
use crate::process::{Audio, block, main_signal, setup};
use crate::spec::{script, trigger};
use crate::{Format, spec};

/// The frames of the block the rendering case runs.
const FRAMES: usize = 64;

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![(
        "a_plugin_without_port_configurations_lists_none",
        lists_none,
    )];
    // VST 3 has no list of configurations.
    if format == Format::Clap {
        let clap: [(&'static str, Case); 6] = [
            ("the_plugin_lists_its_port_configurations", listed),
            (
                "a_selected_configuration_changes_the_ports_and_renders",
                selected,
            ),
            ("the_current_configuration_follows_a_selection", current),
            ("a_refused_selection_leaves_the_ports", refused),
            (
                "an_activation_with_the_selected_ports_keeps_the_configuration",
                kept,
            ),
            (
                "a_configuration_that_cannot_be_read_fails_the_call",
                unreadable,
            ),
        ];
        list.extend(clap);
    }
    list
}

/// The test plugin with the script `word` and the configuration extensions `trigger` gives it.
fn with_configurations(context: &CaseContext<'_>, word: u32, trigger: u8) -> Plugin {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, word, trigger);
    plugin
}

fn select(plugin: &mut Plugin, id: u32) {
    plugin
        .select_port_config(PortConfigId::new(id))
        .unwrap_or_else(|e| panic!("select {id}: {e}"));
}

fn current_of(plugin: &mut Plugin) -> Option<u32> {
    let current = plugin.current_port_config().expect("the current one");
    current.map(PortConfigId::get)
}

fn listed(context: &CaseContext<'_>) {
    for trigger in [trigger::PORT_CONFIGS, trigger::PORT_CONFIGS_WITHOUT_INFO] {
        let mut plugin = with_configurations(context, 0, trigger);
        let configs = plugin.port_configs().expect("configurations");
        assert_eq!(configs, spec::port_configs(), "{trigger}");
        close(plugin);
    }
}

fn selected(context: &CaseContext<'_>) {
    let mut plugin = with_configurations(context, 0, trigger::PORT_CONFIGS);
    select(&mut plugin, spec::TWO_OUTPUTS);
    let ports = plugin.ports().expect("ports");
    assert_eq!(ports, spec::two_output_ports());
    let (controller, mut processor) = plugin
        .activate::<f32>(setup(Layout::default_for(&ports)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.activation().ports(), &ports);
    let inputs = [
        main_signal(1, FRAMES),
        Audio::new(1, FRAMES, |_, i| (5000 + i) as f32),
    ];
    let mut outputs = [Audio::unwritten(1, FRAMES), Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    // `main[c][i] = 1000c + i`: the main output adds the aux input and 1, the second takes 1 or 2 from the main input.
    let plane = |samples: &dyn Fn(usize) -> f32| (0..FRAMES).map(samples).collect::<Vec<_>>();
    assert_eq!(outputs[0].plane(0), plane(&|i| (i + 5000 + i + 1) as f32));
    assert_eq!(outputs[1].plane(0), plane(&|i| i as f32 - 1.0));
    assert_eq!(outputs[1].plane(1), plane(&|i| i as f32 - 2.0));
    let mut plugin = deactivate(controller, processor);
    select(&mut plugin, spec::STEREO_CONFIG);
    assert_eq!(plugin.ports().expect("ports"), spec::ports(context.format));
    close(plugin);
}

/// With `audio-ports-config-info` the selected configuration is told; without it, none is.
fn current(context: &CaseContext<'_>) {
    let mut plugin = with_configurations(context, 0, trigger::PORT_CONFIGS);
    assert_eq!(current_of(&mut plugin), Some(spec::STEREO_CONFIG));
    for id in [spec::TWO_OUTPUTS, spec::MONO_CONFIG] {
        select(&mut plugin, id);
        assert_eq!(current_of(&mut plugin), Some(id));
    }
    close(plugin);
    // A mono main input and a stereo main output, asked through `configurable-audio-ports`, are no configuration.
    let mut plugin = with_configurations(context, 0, trigger::PORT_CONFIGS);
    let ports = plugin.ports().expect("ports");
    let mixed = Layout::default_for(&ports)
        .with(Direction::Input, 0, Some(ChannelMap::MONO))
        .expect("a main input");
    let (controller, processor) = plugin
        .activate::<f32>(setup(mixed))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let mut plugin = deactivate(controller, processor);
    assert_eq!(current_of(&mut plugin), None);
    close(plugin);
    let mut plugin = with_configurations(context, 0, trigger::PORT_CONFIGS_WITHOUT_INFO);
    assert_eq!(current_of(&mut plugin), None);
    select(&mut plugin, spec::TWO_OUTPUTS);
    assert_eq!(current_of(&mut plugin), None);
    close(plugin);
}

/// A selection the plugin refuses, and an id it has no configuration for, are `Refused`, with the ports as they were.
fn refused(context: &CaseContext<'_>) {
    for (word, id) in [
        (script::REFUSE_LAYOUT, spec::TWO_OUTPUTS),
        (0, 99),
        // CLAP's invalid id.
        (0, u32::MAX),
    ] {
        let mut plugin = with_configurations(context, word, trigger::PORT_CONFIGS);
        let error = plugin
            .select_port_config(PortConfigId::new(id))
            .expect_err("not selected");
        assert_eq!(error.kind(), ErrorKind::Refused, "{id}: {error}");
        assert!(
            error.reason().starts_with("select_port_config: "),
            "{error}"
        );
        assert_eq!(plugin.ports().expect("ports"), spec::ports(context.format));
        assert_eq!(current_of(&mut plugin), Some(spec::STEREO_CONFIG));
        close(plugin);
    }
}

/// An activation with a layout made from the selected ports selects nothing again. The plugin changes its channels
/// through configurations alone, so anything it was asked is a selection, which it records.
fn kept(context: &CaseContext<'_>) {
    let mut plugin = with_configurations(context, script::FIXED_LAYOUT, trigger::PORT_CONFIGS);
    select(&mut plugin, spec::TWO_OUTPUTS);
    let ports = plugin.ports().expect("ports");
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(Layout::default_for(&ports)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.activation().ports(), &ports);
    let saved = controller_transcripts(&mut controller).swap_remove(0);
    let asked: Vec<(u32, f64)> = saved.of(Kind::Layout).map(|r| (r.id, r.value)).collect();
    assert_eq!(
        asked,
        spec::layout_records(Format::Clap),
        "the one selection"
    );
    let mut plugin = deactivate(controller, processor);
    assert_eq!(current_of(&mut plugin), Some(spec::TWO_OUTPUTS));
    close(plugin);
}

/// A list with a configuration that cannot be read fails the list, and an activation that needs it.
fn unreadable(context: &CaseContext<'_>) {
    let mut plugin = with_configurations(
        context,
        script::FIXED_LAYOUT,
        trigger::PORT_CONFIGS_UNREADABLE,
    );
    let error = plugin.port_configs().expect_err("one cannot be read");
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    assert!(error.reason().starts_with("port_configs: "), "{error}");
    let ports = plugin.ports().expect("ports");
    let mono = Layout::new(
        &ports,
        vec![Some(ChannelMap::MONO), None],
        vec![Some(ChannelMap::MONO)],
    )
    .expect("one entry per audio port");
    let Err(failed) = plugin.activate::<f32>(setup(mono)) else {
        panic!("the activation happened");
    };
    let (mut plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    assert!(error.reason().starts_with("activate: "), "{error}");
    let saved = transcripts(&mut plugin).swap_remove(0);
    let selections = saved.of(Kind::Layout);
    assert_eq!(selections.count(), 0, "nothing was selected");
}

/// A CLAP plugin without `audio-ports-config`, and any VST 3 plugin, has no configurations.
fn lists_none(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    assert_eq!(plugin.port_configs().expect("not an error"), []);
    assert_eq!(current_of(&mut plugin), None);
    let error = plugin
        .select_port_config(PortConfigId::new(spec::STEREO_CONFIG))
        .expect_err("nothing to select");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(
        error.reason().starts_with("select_port_config: "),
        "{error}"
    );
    close(plugin);
}
