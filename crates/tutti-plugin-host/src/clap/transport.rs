//! A block's transport as CLAP takes it (`clap_event_transport`): a flag for each thing the app
//! knows.

use tutti_clap::{
    BeatsTimeline, LoopRange, SecondsTimeline, SignatureNumber, Tempo, TimeSignature,
};
use tutti_plugin_types::{ErrorKind, Transport};
use tutti_units::{Beat, SampleRate};

use tutti_plugin_types::ProcessError;

/// `at` for the binding, which refuses a time CLAP's fixed point cannot carry. No pre-roll is told
/// and the tempo has no increment: the app says neither.
pub(crate) fn transport(
    at: &Transport,
    rate: SampleRate,
) -> Result<tutti_clap::Transport, ProcessError> {
    let finite = |beat: Option<Beat>| beat.is_none_or(|beat| beat.get().is_finite());
    // A position one timeline does not carry still is not one to work from.
    if !(finite(at.beat) && finite(at.bar.map(|bar| bar.bar_start))) {
        return Err(invalid(
            "process: a position of the transport is not finite",
        ));
    }
    let mut told = tutti_clap::Transport::default()
        .with_playing(at.playing)
        .with_recording(at.recording)
        .with_loop_active(at.loop_range.is_some());
    if let Some(tempo) = at.tempo {
        told = told.with_tempo(Tempo::new(tempo));
    }
    if let Some(bar) = at.bar {
        let number = |n: u32| u16::try_from(n).ok().and_then(SignatureNumber::new);
        let beats = number(bar.signature.beats_per_bar().get());
        if let Some((beats, note)) = beats.zip(number(bar.signature.note_value().get())) {
            told = told.with_time_signature(TimeSignature::new(beats, note));
        }
    }
    // The position and the bar are under one flag, so a position with no bar, or a bar with no position, is not told:
    // a plugin would take the number made up for the other.
    if let Some((beat, bar)) = at.beat.zip(at.bar) {
        let number = i32::try_from(bar.bar.index())
            .map_err(|_| invalid("process: the transport's bar number is outside i32"))?;
        let mut beats = BeatsTimeline::new(beat, bar.bar_start, number);
        if let Some(range) = at
            .loop_range
            .and_then(|range| LoopRange::new(range.start(), range.end()))
        {
            beats = beats.with_loop_range(range);
        }
        told = told.with_beats(beats);
    }
    if let Some(time) = at.project_time {
        let position = time.to_seconds(rate);
        let mut seconds = SecondsTimeline::new(position);
        // A tempo whose beat has no finite length converts nothing.
        let tempo = at
            .tempo
            .filter(|tempo| tempo.to_beat_period().get().is_finite());
        if let Some(((range, tempo), beat)) = at.loop_range.zip(tempo).zip(at.beat) {
            let at_beat = |bound: Beat| position + (bound - beat).to_seconds(tempo);
            if let Some(range) = LoopRange::new(at_beat(range.start()), at_beat(range.end())) {
                seconds = seconds.with_loop_range(range);
            }
        }
        told = told.with_seconds(seconds);
    }
    Ok(told)
}

fn invalid(reason: &'static str) -> ProcessError {
    ProcessError::new(ErrorKind::InvalidInput, reason)
}
