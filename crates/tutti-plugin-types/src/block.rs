//! A block of audio for a plugin, and what the plugin sends back.

use std::fmt;
use std::num::NonZeroU32;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_units::{Frame, Losses, Samples};

use crate::{Capacity, OutEvent, ParamChange, Transport};

/// One block of audio for a plugin to process: how long it is, and the buffers to read and write.
///
/// Pass one buffer for each **active** port, in the order the plugin lists its ports. Leave out
/// inactive ports. Each buffer has exactly `frames` samples per channel, and the channels the
/// [`Layout`](crate::Layout) gives its port. For a plugin in a server, set only the inputs here,
/// and pass the outputs to `Processor::recv_deadline`.
///
/// # Examples
///
/// A block with one stereo input and one stereo output:
///
/// ```
/// use tutti_buffers::{ChannelCount, Planes, PlanesMut};
/// use tutti_plugin_types::Process;
/// use tutti_units::Samples;
///
/// const BLOCK_SIZE: usize = 64;
///
/// // All the samples of the left channel, then all those of the right.
/// let input = [0.0_f32; 2 * BLOCK_SIZE];
/// let mut output = [0.0_f32; 2 * BLOCK_SIZE];
///
/// let inputs = [Planes::new(&input, ChannelCount::STEREO)?];
/// let mut outputs = [PlanesMut::new(&mut output, ChannelCount::STEREO)?];
/// let block = Process::new(Samples::new(BLOCK_SIZE))
///     .audio_in(&inputs)
///     .audio_out(&mut outputs);
/// # let _ = block;
/// # Ok::<(), tutti_buffers::BufferError>(())
/// ```
///
/// Tell the plugin the time and the tempo too, so that it stays in time with your song:
///
/// ```
/// use tutti_plugin_types::{Process, Transport};
/// use tutti_units::{Bpm, Frame, Samples};
///
/// let transport = Transport {
///     playing: true,
///     tempo: Bpm::new(120.0),
///     ..Transport::default()
/// };
/// let block: Process<f32> = Process::new(Samples::new(64))
///     // Your app has processed 48000 samples before this block.
///     .steady_time(Frame::new(48_000))
///     .transport(transport);
/// assert_eq!(block.frames, Samples::new(64));
/// assert_eq!(block.transport, Some(transport));
/// ```
#[non_exhaustive]
pub struct Process<'a, 'b, 'c, F: Float> {
    /// The length of the block, in samples per channel.
    pub frames: Samples,
    /// The [steady time](Self::steady_time), if told.
    pub steady_time: Option<Frame>,
    /// The [transport](Self::transport), if told.
    pub transport: Option<Transport>,
    /// The [input views](Self::audio_in).
    pub audio_in: &'a [Planes<'c, F>],
    /// The [output views](Self::audio_out).
    pub audio_out: &'b mut [PlanesMut<'c, F>],
}

impl<'a, 'b, 'c, F: Float> Process<'a, 'b, 'c, F> {
    /// Creates a block of `frames` samples per channel, with no buffers.
    ///
    /// See [`Process`] for an example.
    #[must_use]
    pub fn new(frames: Samples) -> Self {
        Process {
            frames,
            steady_time: None,
            transport: None,
            audio_in: &[],
            audio_out: &mut [],
        }
    }

    /// Sets how many samples your app has processed so far.
    ///
    /// Unlike the position in the song, this only goes forward: it does not stop or jump back when
    /// playback does. A CLAP plugin refuses a time that goes backward, unless you reset the
    /// processor first.
    ///
    /// See [`Process`] for an example.
    #[must_use]
    pub fn steady_time(mut self, time: Frame) -> Self {
        self.steady_time = Some(time);
        self
    }

    /// Tells the plugin where the playback position is at the start of this block, and the tempo.
    ///
    /// Plugins use it to stay in time with your song. It is only for this block, so pass it with
    /// every one. See [`Process`] for an example.
    ///
    /// # Format details
    ///
    /// - Without a transport, a CLAP plugin assumes that the app has no timeline, and a VST 3
    ///   plugin that playback is stopped at 0.
    /// - A field that is `None` is left out. VST 3 cannot leave out the project time, so it gets 0.
    /// - A CLAP plugin gets the position in beats, the loop in beats and the bar only if both
    ///   [`beat`](Transport::beat) and [`bar`](Transport::bar) are set. The time signature needs
    ///   only the bar.
    /// - If the project time, the tempo and [`beat`](Transport::beat) are set, a CLAP plugin also
    ///   gets the loop in seconds, worked out with the tempo of this block. This is exact only if
    ///   the tempo does not change.
    /// - An Audio Unit is told the tempo, the time signature and the position in beats only if the
    ///   tempo is set. The ones that are `None` are then 4/4 and the start of the song.
    /// - The block fails with [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput) if a
    ///   position is infinite or NaN, or, for CLAP, beyond about 4.29 billion beats or seconds or a
    ///   bar number that does not fit in an `i32`.
    #[must_use]
    pub fn transport(mut self, transport: Transport) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Sets the audio the plugin reads: one buffer for each active input port.
    ///
    /// See [`Process`] for an example.
    #[must_use]
    pub fn audio_in(mut self, inputs: &'a [Planes<'c, F>]) -> Self {
        self.audio_in = inputs;
        self
    }

    /// Sets where the plugin writes its audio: one buffer for each active output port.
    ///
    /// If the block fails, the contents are meaningless: fill the buffers with silence.
    ///
    /// See [`Process`] for an example.
    #[must_use]
    pub fn audio_out(mut self, outputs: &'b mut [PlanesMut<'c, F>]) -> Self {
        self.audio_out = outputs;
        self
    }
}

impl<F: Float> fmt::Debug for Process<'_, '_, '_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Process")
            .field("frames", &self.frames)
            .field("steady_time", &self.steady_time)
            .field("transport", &self.transport)
            .field("audio_in", &self.audio_in.len())
            .field("audio_out", &self.audio_out.len())
            .finish()
    }
}

/// What a plugin says after a block about whether it needs more blocks.
///
/// A plugin that needs no more blocks can be left out of your processing until it has something to
/// do again. You can also keep processing it.
///
/// # Format details
///
/// These are CLAP's four answers, which a CLAP plugin gives itself. VST 3 plugins and Audio Units
/// give none, so the hosting answers by their formats' rules, from the tail they report:
/// [`Tail`](Self::Tail) for a tail that ends, and [`Continue`](Self::Continue) for an endless one
/// or one the plugin has not said. An instrument may report a tail of 0 and still have a release,
/// so before you leave a plugin out, look at whether a note sounds and whether its output is quiet,
/// not at its tail alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ProcessStatus {
    /// Keep processing.
    Continue,
    /// Keep processing until the output is quiet.
    ContinueIfNotQuiet,
    /// The plugin is producing its tail: keep processing until the tail is over.
    Tail,
    /// Nothing to do: you can stop until there is input or an event, or the plugin sends
    /// [`Notice::ProcessRequested`](crate::Notice::ProcessRequested).
    Sleep,
}

/// The notes, note expressions, MIDI messages and parameter values a plugin sends back.
///
/// Create one before the audio starts and pass it to every block. Each block replaces what is in
/// it. It never allocates after it was created, so there is a limit to what fits; the rest is
/// counted in [`losses`](Self::losses).
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Capacity, OutEvent, Output};
///
/// let output = Output::new(&Capacity::default());
///
/// // ... `processor.process(block, &mut output)` ...
///
/// for event in output.events() {
///     match event.value {
///         OutEvent::NoteOn { key, .. } => println!("{key:?} starts at sample {}", event.offset.get()),
///         OutEvent::SysEx { data, .. } => println!("a SysEx message of {} bytes", data.len()),
///         _ => {}
///     }
/// }
/// for change in output.params() {
///     println!("{:?} is now {:?}", change.value.id, change.value.value);
/// }
/// ```
///
/// # Details
///
/// - When your user moves a knob in the plugin's window, that is not in here. You get it as a
///   [`Notice`](crate::Notice).
/// - These are never in the lists, and are counted in [`losses`](Self::losses):
///   - system messages other than SysEx
///   - a value for a single note
///   - a value or knob movement of a parameter the plugin does not have
///   - a value outside its range
///   - a knob movement that ends before it begins
///   - a CLAP note-off that is not for one key, or a CLAP note expression on no one port
///   - a VST 3 note expression of a type that is not one of [`Expression`](crate::Expression)'s
/// - VST 3 key pressure and controller events are MIDI messages here.
pub struct Output {
    /// Never longer than `most_events`.
    events: Vec<Timed<Stored>>,
    most_events: usize,
    /// The bytes of the SysEx messages in `events`, one after another. Never longer than
    /// `most_sysex`.
    sysex: Vec<u8>,
    most_sysex: usize,
    /// Never longer than `most_params`.
    params: Vec<Timed<ParamChange>>,
    most_params: usize,
    lost: Losses,
}

/// An event as [`Output`] keeps it: a SysEx message's bytes are a range of the output's own.
#[derive(Clone, Copy)]
enum Stored {
    /// Any event but a SysEx message, which borrows nothing.
    Event(OutEvent<'static>),
    SysEx {
        port: u16,
        start: usize,
        len: usize,
    },
}

/// The events of an [`Output`], in the order they happen: see [`Output::events`].
///
/// A SysEx message's bytes are borrowed from the output.
#[derive(Clone)]
pub struct OutEvents<'a> {
    events: std::slice::Iter<'a, Timed<Stored>>,
    sysex: &'a [u8],
}

impl<'a> OutEvents<'a> {
    fn lend(&self, stored: &Timed<Stored>) -> Timed<OutEvent<'a>> {
        let event = match stored.value {
            Stored::Event(event) => event,
            Stored::SysEx { port, start, len } => OutEvent::SysEx {
                port,
                data: &self.sysex[start..start + len],
            },
        };
        Timed::new(stored.offset, event)
    }
}

impl<'a> Iterator for OutEvents<'a> {
    type Item = Timed<OutEvent<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let stored = self.events.next()?;
        Some(self.lend(stored))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.events.size_hint()
    }
}

impl DoubleEndedIterator for OutEvents<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let stored = self.events.next_back()?;
        Some(self.lend(stored))
    }
}

impl ExactSizeIterator for OutEvents<'_> {}

impl std::iter::FusedIterator for OutEvents<'_> {}

impl fmt::Debug for OutEvents<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.clone()).finish()
    }
}

impl Output {
    /// Creates an empty output with the room `capacity` asks for: [`Capacity::out_events`] events,
    /// [`Capacity::out_sysex_bytes`] bytes of SysEx messages and [`Capacity::out_param_changes`]
    /// parameter values for each block.
    ///
    /// See [`Output`] for an example.
    #[must_use]
    pub fn new(capacity: &Capacity) -> Output {
        let size = |n: NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let (most_events, most_params) =
            (size(capacity.out_events), size(capacity.out_param_changes));
        let most_sysex = size(capacity.out_sysex_bytes);
        Output {
            events: Vec::with_capacity(most_events),
            most_events,
            sysex: Vec::with_capacity(most_sysex),
            most_sysex,
            params: Vec::with_capacity(most_params),
            most_params,
            lost: Losses::ZERO,
        }
    }

    /// Returns the notes, note expressions and MIDI messages of the last block, in the order they
    /// happen.
    #[must_use]
    pub fn events(&self) -> OutEvents<'_> {
        OutEvents {
            events: self.events.iter(),
            sysex: &self.sysex,
        }
    }

    /// Returns the parameter values the plugin changed in the last block, in the order they happen.
    #[must_use]
    pub fn params(&self) -> &[Timed<ParamChange>] {
        &self.params
    }

    /// Returns how many events and values did not end up in this output, since it was created.
    ///
    /// The cause says why. What has no form here or nowhere to go, such as a value of no
    /// parameter or a kind of message the events do not have, is `refused`. What could not be
    /// read, or found the output full, is `lost`.
    ///
    /// What the processor itself had no room for is counted in
    /// [`output_lost`](crate::ProcessorCounts::output_lost) instead.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.lost
    }

    /// Empties both lists. The room and the count of [`losses`](Self::losses) items stay. A host
    /// calls this before each block.
    pub fn clear(&mut self) {
        self.events.clear();
        self.sysex.clear();
        self.params.clear();
    }

    /// Adds an event at `event.offset` samples into the block. A host calls this, in the order the
    /// events happen.
    ///
    /// The bytes of a SysEx message are copied.
    ///
    /// If the list is full, or a SysEx message does not fit whole in the room that is left for
    /// bytes, the event is counted in [`losses`](Self::losses). It does not allocate.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_events::Timed;
    /// use tutti_plugin_types::{Capacity, OutEvent, Output};
    /// use tutti_units::Samples;
    ///
    /// let mut output = Output::new(&Capacity::default());
    /// let message = [0xF0, 0x7E, 0xF7];
    /// let event = OutEvent::SysEx { port: 0, data: &message };
    /// output.push_event(Timed::new(Samples::new(32), event));
    /// assert_eq!(output.events().next(), Some(Timed::new(Samples::new(32), event)));
    /// ```
    pub fn push_event(&mut self, event: Timed<OutEvent<'_>>) {
        let Timed {
            offset,
            value: event,
        } = event;
        if self.events.len() >= self.most_events {
            return self.add_lost(Losses::lost(1));
        }
        let stored = match event {
            OutEvent::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            } => Stored::Event(OutEvent::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            }),
            OutEvent::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            } => Stored::Event(OutEvent::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            }),
            OutEvent::NoteExpression {
                port,
                channel,
                key,
                id,
                expression,
            } => Stored::Event(OutEvent::NoteExpression {
                port,
                channel,
                key,
                id,
                expression,
            }),
            OutEvent::Midi {
                port,
                channel,
                message,
            } => Stored::Event(OutEvent::Midi {
                port,
                channel,
                message,
            }),
            OutEvent::SysEx { port, data } => {
                let (start, len) = (self.sysex.len(), data.len());
                if len > self.most_sysex - start {
                    return self.add_lost(Losses::lost(1));
                }
                self.sysex.extend_from_slice(data);
                Stored::SysEx { port, start, len }
            }
        };
        self.events.push(Timed::new(offset, stored));
    }

    /// Adds a parameter value at `change.offset` samples into the block. A host calls this, in the
    /// order the changes happen, or calls [`sort_params`](Self::sort_params) at the end.
    ///
    /// If the list is full, the value is counted in [`losses`](Self::losses).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_events::Timed;
    /// use tutti_param::ParamId;
    /// use tutti_plugin_types::{Capacity, Output, ParamChange};
    /// use tutti_units::{Normalized, Samples};
    ///
    /// let mut output = Output::new(&Capacity::default());
    /// let change = ParamChange {
    ///     id: ParamId::new(7),
    ///     value: Normalized::new(0.5).unwrap(),
    /// };
    /// output.push_param(Timed::new(Samples::ZERO, change));
    /// assert_eq!(output.params(), [Timed::new(Samples::ZERO, change)]);
    /// ```
    pub fn push_param(&mut self, change: Timed<ParamChange>) {
        if self.params.len() < self.most_params {
            self.params.push(change);
        } else {
            self.add_lost(Losses::lost(1));
        }
    }

    /// Sorts the values by when they happen, and those at the same time by id. It does not
    /// allocate.
    ///
    /// Values of the same parameter at the same offset may end up in any order.
    pub fn sort_params(&mut self) {
        self.params
            .sort_unstable_by_key(|change| (change.offset, change.value.id));
    }

    /// Adds to the count of [`losses`](Self::losses) items. A host calls this.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::{Capacity, Output};
    /// use tutti_units::Losses;
    ///
    /// let mut output = Output::new(&Capacity::default());
    /// output.add_lost(Losses::lost(2));
    /// output.add_lost(Losses::lost(1));
    /// assert_eq!(output.losses(), Losses::lost(3));
    /// ```
    pub fn add_lost(&mut self, losses: Losses) {
        self.lost += losses;
    }
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("events", &self.events.len())
            .field("params", &self.params.len())
            .field("losses", &self.losses())
            .finish()
    }
}
