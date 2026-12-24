//! The app's transport as the two answers an Audio Unit asks its host for.

use tutti_au::{MusicalContext, TransportFlags, TransportState};
use tutti_music::TimeSignature;
use tutti_plugin_types::{ErrorKind, ProcessError, Transport};
use tutti_units::{Beat, BeatDuration, SampleRate, Samples};

/// The musical context at a block's start, for a transport with a tempo. A unit is given all of it or nothing, and the
/// tempo is what most ask for: a position the app does not tell is the start of a song, and a meter 4/4.
pub(crate) fn musical_context(
    at: &Transport,
    rate: SampleRate,
) -> Result<Option<MusicalContext>, ProcessError> {
    let Some(tempo) = at.tempo else {
        return Ok(None);
    };
    let beat = at.beat.unwrap_or(Beat::ZERO);
    let bar_start = at.bar.map_or(Beat::ZERO, |bar| bar.bar_start);
    if !(beat.get().is_finite() && bar_start.get().is_finite()) {
        return Err(ProcessError::new(
            ErrorKind::InvalidInput,
            "process: a position of the transport is not finite",
        ));
    }
    let to_next = BeatDuration::new(beat.get().ceil() - beat.get()).to_seconds(tempo);
    Ok(Some(MusicalContext {
        tempo,
        time_signature: at.bar.map_or(TimeSignature::default(), |bar| bar.signature),
        beat_position: beat,
        samples_to_next_beat: to_next.to_samples(rate),
        measure_downbeat: bar_start,
    }))
}

/// Follows the transport from block to block, to tell a unit when it started, stopped or jumped.
#[derive(Debug, Default)]
pub(crate) struct Follower {
    /// Whether the last block played, and the position the next one has when nothing jumps.
    last: Option<(bool, i64)>,
}

impl Follower {
    /// The state at the start of a block of `frames`.
    pub(crate) fn state(&mut self, at: &Transport, frames: Samples) -> TransportState {
        let position = at.project_time.map_or(0, |time| time.get());
        let mut flags = TransportFlags::empty();
        flags.set(
            TransportFlags::CHANGED,
            self.last != Some((at.playing, position)),
        );
        flags.set(TransportFlags::MOVING, at.playing);
        flags.set(TransportFlags::RECORDING, at.recording);
        flags.set(TransportFlags::CYCLING, at.loop_range.is_some());
        let moves = at.playing && at.project_time.is_some();
        let moved = if moves { frames.get() as i64 } else { 0 };
        self.last = Some((at.playing, position.saturating_add(moved)));
        TransportState {
            flags,
            sample_position: position,
            cycle: at.loop_range,
        }
    }
}
