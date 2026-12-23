//! The track a CLAP plugin is on (`track-info.h`): what the app gives through `as_clap_mut` is what the plugin reads.

use tutti_plugin_host::tutti_clap::TrackInfo;
use tutti_plugin_host::tutti_clap::rgb::RGBA8;
use tutti_shared_plugin::transcript::{Kind, Record};

use crate::cases::{Case, Ctx, close, controller_transcripts, deactivate, load, transcripts};
use crate::process::{layout, setup};

pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![(
        "the_plugin_reads_the_track_it_is_given",
        the_plugin_reads_the_track_it_is_given,
    )]
}

/// The records of the track, in order.
fn track(records: &[Record]) -> Vec<(Kind, u32, f64)> {
    records
        .iter()
        .filter(|r| matches!(r.kind, Kind::Track | Kind::TrackName | Kind::TrackColor))
        .map(|r| (r.kind, r.id, r.value))
        .collect()
}

fn the_plugin_reads_the_track_it_is_given(ctx: &Ctx<'_>) {
    let drums = TrackInfo::default()
        .with_name("Drums")
        .with_color(RGBA8::new(0x11, 0x22, 0x33, 0x44))
        .with_audio(2, None);
    // `track-info.h`: HAS_TRACK_NAME, HAS_TRACK_COLOR and HAS_AUDIO_CHANNEL.
    let flags = 0b111;
    let expected = [
        (Kind::Track, flags, 1.0),
        (Kind::TrackName, u32::from_le_bytes(*b"Drum"), 5.0),
        (Kind::TrackColor, 0x4411_2233, 2.0),
    ];

    let mut plugin = load(ctx);
    plugin
        .as_clap_mut()
        .expect("a CLAP plugin")
        .update_track_info(Some(drums.clone()))
        .expect("the track is one CLAP can say");
    assert_eq!(track(&transcripts(&mut plugin)[0].records), expected);

    let layout = layout(ctx, false);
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
