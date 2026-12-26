//! A block's transport as VST 3 takes it (`ProcessContext`): every field the app knows, whatever
//! the plugin's `IProcessContextRequirements` asks for. A chord, an SMPTE time and a MIDI clock are
//! not the app's to say here.

use tutti_plugin_types::Transport;
use tutti_units::FrameOffset;
use tutti_vst3::{LoopRange, SignatureNumber, TimeSignature};

/// `at` for the binding, which refuses a position that is not finite. The project time in samples
/// is always valid to a plugin, so an unknown one is 0.
pub(crate) fn transport(at: &Transport) -> tutti_vst3::Transport {
    let number = |n: u32| i32::try_from(n).ok().and_then(SignatureNumber::new);
    let mut told = tutti_vst3::Transport::new();
    told.project_time_samples = at.project_time.map_or(0, FrameOffset::get);
    told.playing = at.playing;
    told.recording = at.recording;
    told.cycle = at
        .loop_range
        .and_then(|range| LoopRange::new(range.start(), range.end()));
    told.cycle_active = told.cycle.is_some();
    told.project_time_music = at.beat;
    told.bar_position = at.bar.map(|bar| bar.bar_start);
    told.tempo = at.tempo;
    told.time_signature = at.bar.and_then(|bar| {
        let beats = number(bar.signature.beats_per_bar().get())?;
        let note = number(bar.signature.note_value().get())?;
        Some(TimeSignature::new(beats, note))
    });
    told
}
