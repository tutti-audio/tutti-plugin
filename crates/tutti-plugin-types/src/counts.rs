use tutti_units::Losses;

/// How often something went wrong on the audio side of a plugin, from `Processor::counts`.
///
/// The numbers only go up; reading them does not reset them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ProcessorCounts {
    /// Blocks that failed.
    pub blocks_lost: Losses,
    /// Events and parameter values from the plugin that did not fit in the
    /// [`Capacity`](crate::Capacity), or that the plugin's format does not allow. A SysEx message
    /// that did not fit whole in [`Capacity::out_sysex_bytes`](crate::Capacity::out_sysex_bytes) is
    /// one. What had no room is `refused`, and a message that broke off is `lost`.
    pub output_lost: Losses,
    /// Events you pushed that did not reach the plugin, because they were refused or their block
    /// failed. An event the format has no form of, one there was no room for and one of a failed
    /// block are `refused`.
    pub input_events_lost: Losses,
    /// Parameter changes and modulations you pushed that did not reach the plugin, because they
    /// were refused or their block failed. So is a change pushed by name that a block left out
    /// for a load asked since the push: it stays lost if that load then fails.
    pub input_params_lost: Losses,
    /// Notes that started while [`Capacity::notes`](crate::Capacity::notes) notes were already
    /// sounding.
    ///
    /// The plugin plays them, but a note without an id is not given one, and `Processor::reset`
    /// does not end them.
    pub notes_untracked: u64,
    /// Note-ons and note-offs sent to a CLAP plugin as MIDI, because the port takes no CLAP notes.
    /// MIDI has no note ids.
    pub notes_as_midi: u64,
    /// Panics that were caught during a block or a flush. In your own process, these are the ones
    /// in the [`with_notify`](crate::Host::with_notify) function you set.
    pub panics: u64,
    /// Times an ARA plugin tried to read audio on the audio thread while playing in real time,
    /// which ARA forbids.
    ///
    /// The plugin got silence instead. This is a bug in the plugin. It may read there when it
    /// renders [offline](crate::ProcessMode::Offline). A read from a task on a thread pool is not
    /// counted.
    pub ara_reads_refused: u64,
}

/// How often something went wrong on the main-thread side of a plugin, from `Controller::counts`.
///
/// The numbers only go up; reading them does not reset them. What happens on the audio side is in
/// [`ProcessorCounts`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ControllerCounts {
    /// Requests the plugin made on a thread where they are not allowed, since it was loaded. They
    /// were refused. This is a bug in the plugin.
    pub wrong_thread_calls: u64,
    /// Panics that were caught on the main-thread side since the plugin was loaded. In your own
    /// process, this includes those in the [`with_notify`](crate::Host::with_notify) function you
    /// set.
    pub panics: u64,
    /// Requests of the plugin that were refused because they came in the middle of another one, or
    /// because your app was using what they would change, such as the run loop's timers. Counted
    /// since the plugin was loaded.
    pub busy_calls: u64,
    /// Things the plugin told your app that were lost because there was no room, since it was
    /// loaded.
    ///
    /// Either your app does not take the notices often enough, or the plugin sends too many.
    pub notices_lost: Losses,
    /// Values the plugin gave outside a parameter's range, since it was activated. The nearest
    /// value in the range was used. This is a bug in the plugin.
    pub values_clamped: u64,
}
