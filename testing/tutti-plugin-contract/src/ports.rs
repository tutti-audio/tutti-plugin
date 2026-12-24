//! The cases of `Plugin::ports`: what a plugin declares of its audio and event ports before it is activated.

use tutti_buffers::{
    AmbisonicFormat, AmbisonicOrder, ChannelCount, ChannelMap, Speaker, SpeakerArrangement,
};

use crate::cases::{Case, Ctx, close, configure, load, trigger_plugin};
use crate::spec::trigger;
use crate::{Format, spec};

/// The port cases that apply to `format`: a case only a format can fail is listed for that format alone.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let common: [(&'static str, Case); 5] = [
        ("ports_are_the_test_plugins", ports_are_the_test_plugins),
        (
            "a_surround_port_is_its_speakers",
            a_surround_port_is_its_speakers,
        ),
        (
            "an_ambisonic_port_is_its_format",
            an_ambisonic_port_is_its_format,
        ),
        ("odd_layout_is_discrete", odd_layout_is_discrete),
        (
            "unreadable_port_fails_the_call",
            unreadable_port_fails_the_call,
        ),
    ];
    let only: Vec<(&'static str, Case)> = match format {
        // CLAP names a port's type, and a port may name none; VST 3 has no such thing.
        Format::Clap => vec![("untyped_port_is_discrete", untyped_port_is_discrete)],
        Format::Vst3 | Format::Au => vec![],
    };
    // A bus of an Audio Unit always has a format to read.
    common
        .into_iter()
        .chain(only)
        .filter(|(name, _)| format != Format::Au || *name != "unreadable_port_fails_the_call")
        .collect()
}

/// Every port, per direction: names, roles, channel maps, default-active and the channels of an event port. The aux
/// input is default-active in CLAP, which has no flag for it, and not in VST 3.
fn ports_are_the_test_plugins(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let ports = plugin.ports().unwrap_or_else(|e| panic!("ports: {e}"));
    assert_eq!(ports, spec::ports(ctx.format));
    close(plugin);
}

/// A layout `ChannelMap` has no name for is `Discrete` with the channel count the plugin declared, and the ports
/// around it are as they were.
fn odd_layout_is_discrete(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::ODD_AUX);
    let mut expected = spec::ports(ctx.format);
    expected.audio_inputs[1].channels = spec::odd_aux();
    let ports = plugin.ports().unwrap_or_else(|e| panic!("ports: {e}"));
    assert_eq!(ports, expected);
    close(plugin);
}

/// A port the layer cannot read fails the call, naming the port, with the binding's error as the cause: skipping it
/// would move the index of every port after it.
fn unreadable_port_fails_the_call(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::BAD_AUX);
    let error = plugin
        .ports()
        .expect_err("a port that cannot be read was skipped");
    assert_eq!(error.kind(), spec::unreadable_port(ctx.format), "{error}");
    assert!(
        error.reason().starts_with("ports: audio input"),
        "the reason names the call and the port: {error}"
    );
    assert!(
        error.reason().contains('1'),
        "the reason names the port's index: {error}"
    );
    assert!(
        std::error::Error::source(&error).is_some(),
        "the binding's error is the cause"
    );
    close(plugin);
}

/// A CLAP port with no type is arbitrary audio: it is read, `Discrete` with its channel count, never skipped.
fn untyped_port_is_discrete(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::UNTYPED_AUX);
    let ports = plugin.ports().unwrap_or_else(|e| panic!("ports: {e}"));
    let mut expected = spec::ports(ctx.format);
    expected.audio_inputs[1].channels = ChannelMap::Discrete(ChannelCount::MONO);
    assert_eq!(ports, expected);
    close(plugin);
}

/// The aux input read as `channels`, the other ports as they were.
fn aux_is(ctx: &Ctx<'_>, told: u8, channels: ChannelMap) {
    let mut plugin = load(ctx);
    trigger_plugin(&mut plugin, 0, told);
    let mut expected = spec::ports(ctx.format);
    expected.audio_inputs[1].channels = channels;
    let ports = plugin.ports().unwrap_or_else(|e| panic!("ports: {e}"));
    assert_eq!(ports, expected);
    close(plugin);
}

/// A 5.1 port is its speakers in the plugin's order: CLAP's channel map FL, FR, FC, LFE, BL, BR, and VST 3's `k51`
/// (L, R, C, Lfe, Ls, Rs).
fn a_surround_port_is_its_speakers(ctx: &Ctx<'_>) {
    // Apple's plain surround pair is at the sides of a layout with a centre, which is how `tutti-au` names it.
    let (left, right) = match ctx.format {
        Format::Clap | Format::Vst3 => (Speaker::BackLeft, Speaker::BackRight),
        Format::Au => (Speaker::SideLeft, Speaker::SideRight),
    };
    let speakers = SpeakerArrangement::new([
        Speaker::FrontLeft,
        Speaker::FrontRight,
        Speaker::FrontCenter,
        Speaker::LowFrequency,
        left,
        right,
    ])
    .expect("six speakers, each once");
    aux_is(ctx, trigger::SURROUND_AUX, ChannelMap::Speakers(speakers));
}

/// A first-order port with ACN ordering and SN3D scaling: CLAP's ambisonic configuration, VST 3's
/// `kAmbi1stOrderACN`.
fn an_ambisonic_port_is_its_format(ctx: &Ctx<'_>) {
    let first = AmbisonicOrder::new(1).expect("the first order");
    aux_is(
        ctx,
        trigger::AMBISONIC_AUX,
        ChannelMap::Ambisonic(AmbisonicFormat::ambix(first)),
    );
}
