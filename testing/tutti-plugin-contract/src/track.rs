//! The track a plugin is on (`track-info.h`, `ivstchannelcontextinfo.h`): what `set_track` gives is what the plugin
//! reads.

use tutti_buffers::ChannelCount;
use tutti_plugin_host::tutti_clap;
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{ErrorKind, TrackInfo};
use tutti_shared_plugin::transcript::{Kind, Record};

use crate::cases::{
    Case, CaseContext, close, controller_transcripts, deactivate, load, transcripts, trigger_plugin,
};
use crate::process::{layout, setup};
use crate::spec::trigger;
use crate::{Format, spec};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("the_plugin_is_told_its_track", told),
        ("a_track_holds_across_activation", holds),
        ("a_track_name_no_format_takes_is_refused", refused),
        ("a_plugin_with_no_use_for_a_track_takes_it", no_support),
    ];
    if format == Format::Clap {
        list.push((
            "the_plugin_reads_the_track_it_is_given",
            the_plugin_reads_the_track_it_is_given,
        ));
    }
    if format == Format::Au {
        // Every Audio Unit has a context name to set: there is none without a use for a track.
        list.retain(|(name, _)| *name != "a_plugin_with_no_use_for_a_track_takes_it");
    }
    list
}

/// The records of the track, in order.
fn track(records: &[Record]) -> Vec<(Kind, u32, f64)> {
    records
        .iter()
        .filter(|r| matches!(r.kind, Kind::Track | Kind::TrackName | Kind::TrackColor))
        .map(|r| (r.kind, r.id, r.value))
        .collect()
}

/// `HAS_TRACK_NAME` and `HAS_TRACK_COLOR` of `track-info.h`, as the plugin records them for both formats.
const NAME: u32 = 0b01;
const COLOR: u32 = 0b10;

fn drums() -> TrackInfo {
    TrackInfo {
        name: Some("Drums".into()),
        color: Some(RGBA8::new(0x11, 0x22, 0x33, 0x44)),
    }
}

/// What the plugin records of [`drums`]: the colour is `0xAARRGGBB`, and no audio channel count is said. An Audio
/// Unit has a name for its track and no colour.
fn drums_read(format: Format) -> [(Kind, u32, f64); 3] {
    if format == Format::Au {
        return [
            (Kind::Track, NAME, 1.0),
            (Kind::TrackName, u32::from_le_bytes(*b"Drum"), 5.0),
            (Kind::TrackColor, 0, 0.0),
        ];
    }
    [
        (Kind::Track, NAME | COLOR, 1.0),
        (Kind::TrackName, u32::from_le_bytes(*b"Drum"), 5.0),
        (Kind::TrackColor, 0x4411_2233, 0.0),
    ]
}

/// The last object of a plugin's transcripts is the one told: CLAP's plugin, VST 3's edit controller.
fn told(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.set_track(&drums()).expect("a track");
    let saved = transcripts(&mut plugin);
    assert_eq!(
        track(&saved.last().expect("a transcript").records),
        drums_read(context.format)
    );
    close(plugin);
}

fn holds(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.set_track(&drums()).expect("a track");
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let records = |saved: &[tutti_shared_plugin::transcript::Saved]| {
        track(&saved.last().expect("a transcript").records)
    };
    let mut expected = drums_read(context.format).to_vec();
    for _ in 0..spec::track_reads_at_activation(context.format) {
        expected.extend(drums_read(context.format));
    }
    assert_eq!(records(&controller_transcripts(&mut controller)), expected);

    // A new name with no colour, while active.
    let bass = TrackInfo {
        name: Some("Bass".into()),
        color: None,
    };
    controller.set_track(&bass).expect("a track");
    let bass_read = [
        (Kind::Track, NAME, 1.0),
        (Kind::TrackName, u32::from_le_bytes(*b"Bass"), 4.0),
        (Kind::TrackColor, 0, 0.0),
    ];
    expected.extend(bass_read);
    assert_eq!(records(&controller_transcripts(&mut controller)), expected);

    let mut plugin = deactivate(controller, processor);
    assert_eq!(records(&transcripts(&mut plugin)), expected);
    plugin.set_track(&drums()).expect("a track");
    expected.extend(drums_read(context.format));
    assert_eq!(records(&transcripts(&mut plugin)), expected);
    close(plugin);
}

fn refused(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let named = |name: String| TrackInfo {
        name: Some(name),
        color: None,
    };
    let error = plugin
        .set_track(&named("a\0b".into()))
        .expect_err("a NUL ends the name");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    let saved = transcripts(&mut plugin);
    assert_eq!(track(&saved.last().expect("a transcript").records), []);
    let long = plugin.set_track(&named("x".repeat(256)));
    assert_eq!(
        long.err().map(|e| e.kind()),
        spec::long_track_name(context.format)
    );
    close(plugin);
}

/// CLAP's plugin without `clap.track-info`; for VST 3, the single-component instrument, which has no `IInfoListener`.
fn no_support(context: &CaseContext<'_>) {
    let mut plugin = match context.format {
        Format::Clap => {
            let mut plugin = load(context);
            trigger_plugin(&mut plugin, 0, trigger::NO_TRACK);
            plugin
        }
        Format::Vst3 => crate::cases::load_single_component(context),
        Format::Au => unreachable!("no case of an Audio Unit's"),
    };
    plugin.set_track(&drums()).expect("not an error");
    if context.format == Format::Clap {
        assert_eq!(track(&transcripts(&mut plugin)[0].records), []);
    }
    close(plugin);
}

/// What CLAP's track says beyond a name and a colour is set through `as_clap_mut`.
fn the_plugin_reads_the_track_it_is_given(context: &CaseContext<'_>) {
    let drums = tutti_clap::TrackInfo::default()
        .with_name("Drums")
        .with_color(RGBA8::new(0x11, 0x22, 0x33, 0x44))
        .with_audio(ChannelCount::STEREO, None);
    // `track-info.h`: HAS_TRACK_NAME, HAS_TRACK_COLOR and HAS_AUDIO_CHANNEL.
    let flags = 0b111;
    let expected = [
        (Kind::Track, flags, 1.0),
        (Kind::TrackName, u32::from_le_bytes(*b"Drum"), 5.0),
        (Kind::TrackColor, 0x4411_2233, 2.0),
    ];

    let mut plugin = load(context);
    plugin
        .as_clap_mut()
        .expect("a CLAP plugin")
        .update_track_info(Some(drums.clone()))
        .expect("the track is one CLAP can say");
    assert_eq!(track(&transcripts(&mut plugin)[0].records), expected);

    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    controller
        .as_clap_mut()
        .expect("a CLAP plugin")
        .update_track_info(None)
        .expect("no track");
    let records = track(&controller_transcripts(&mut controller)[0].records);
    assert_eq!(records.last(), Some(&(Kind::Track, 0, 0.0)));
    close(deactivate(controller, processor));
}
