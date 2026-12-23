use tutti_units::Losses;

/// The counts of a host's processor, from `Processor::counts`: cumulative, never reset on read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ProcessorCounts {
    /// Blocks `Processor::process` returned an error for.
    pub blocks_lost: Losses,
    /// Events and parameter points the plugin wrote that did not fit the activation's lists
    /// ([`Capacity`](crate::Capacity)) or that the format does not allow.
    pub events_lost: Losses,
    /// Events pushed for the plugin that did not reach it: refused by
    /// `Processor::push_event`, or pushed for a block that returned an error.
    pub events_dropped: Losses,
    /// Parameter changes and modulations pushed for the plugin that did not reach it: refused by
    /// `Processor::push_param` or `Processor::push_modulation`, or pushed for a block that returned an error.
    pub params_dropped: Losses,
    /// Note-ons given to the plugin with the note table full
    /// ([`Capacity::notes`](crate::Capacity::notes)): each went with no id of the layer's, and
    /// `Processor::reset` sends no note-off for it.
    pub notes_untracked: u64,
    /// Note-ons and note-offs given to a CLAP port that takes MIDI and no CLAP note events: each went as a MIDI
    /// message, which carries no note id.
    pub notes_as_midi: u64,
    /// Panics caught on the audio side and stopped: of the host's wake, when the plugin raised it from a block or a
    /// flush.
    pub panics: u64,
    /// ARA audio reads the plugin made on the audio thread while it processed in real time, which ARA forbids: each was
    /// answered as failed, with silence. The plugin has a bug, and is silent where it needs that audio; it may read
    /// when it renders [offline](crate::ProcessMode::Offline). A read from a thread pool's task is not counted here.
    pub ara_reads_refused: u64,
}

/// The counts of a host's controller, from `Controller::counts`: what happened on the main side, cumulative and never
/// reset on read. The audio side's are [`ProcessorCounts`]; nothing is counted in both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ControllerCounts {
    /// Host callbacks refused for the thread the plugin made them on, since it was loaded. The plugin has a bug, and
    /// what it asked did not happen.
    pub wrong_thread_calls: u64,
    /// Panics caught on the main side and stopped, since the plugin was loaded: of the host's wake, say.
    pub panics: u64,
    /// Host callbacks refused because they were re-entrant or what they needed was in use, since the plugin was
    /// loaded. The plugin got a refusal it may not handle.
    pub busy_calls: u64,
    /// Commands the plugin made that the binding's queue did not take, since it was loaded: the app does not read
    /// them often enough, or the plugin floods it.
    pub notices_lost: Losses,
    /// Values the plugin reported outside a parameter's range and that were brought into it, over this activation.
    /// The plugin has a bug, and `Controller::value` is not what it said.
    pub values_clamped: u64,
}
