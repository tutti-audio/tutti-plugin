use std::fmt;

use tutti_units::Samples;

use crate::{Error, ErrorKind, ProcessError};

/// Checks that an item at `offset` can follow one at `last` in the list of a block of `max_block`
/// frames that has `room` for it or not.
///
/// # Errors
///
/// [`PastBlock`](PushErrorKind::PastBlock), [`Unsorted`](PushErrorKind::Unsorted) or
/// [`Full`](PushErrorKind::Full), checked in that order.
///
/// # Examples
///
/// Items pushed into a block of 512 samples, after one at sample 100:
///
/// ```
/// use tutti_plugin_types::{PushErrorKind, check_place};
/// use tutti_units::Samples;
///
/// let check = |offset, room| check_place(Samples::new(offset), Some(Samples::new(100)), 512, room);
/// assert_eq!(check(100, true), Ok(()));
/// assert_eq!(check(99, true), Err(PushErrorKind::Unsorted));
/// assert_eq!(check(512, true), Err(PushErrorKind::PastBlock));
/// assert_eq!(check(200, false), Err(PushErrorKind::Full));
/// ```
pub fn check_place(
    offset: Samples,
    last: Option<Samples>,
    max_block: usize,
    room: bool,
) -> Result<(), PushErrorKind> {
    if offset.get() >= max_block {
        Err(PushErrorKind::PastBlock)
    } else if last.is_some_and(|last| offset < last) {
        Err(PushErrorKind::Unsorted)
    } else if !room {
        Err(PushErrorKind::Full)
    } else {
        Ok(())
    }
}

/// Why an event or a parameter change was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PushErrorKind {
    /// There is no room left in this block.
    ///
    /// The limits are [`Capacity::events`](crate::Capacity::events) events with at most 64 KiB of
    /// SysEx data, and [`Capacity::param_changes`](crate::Capacity::param_changes) parameter
    /// changes and modulations. VST 3 also allows changes of at most 128 different parameters, and
    /// MIDI messages that change a parameter count as changes.
    Full,
    /// It happens before the last one you pushed. Push things in the order they happen.
    ///
    /// Events, parameter changes and modulations each have their own order.
    Unsorted,
    /// Its offset is not within the largest block the plugin was activated for.
    PastBlock,
    /// The plugin has no event input with this index.
    NoSuchPort,
    /// The port has no such channel.
    NoSuchChannel,
    /// The plugin has no parameter with this id.
    NoSuchParam,
    /// The parameter is read-only.
    ReadOnly,
    /// The CLAP plugin gave the parameter an invalid range.
    InvalidRange,
    /// The parameter cannot be automated. It can still be changed.
    NotAutomatable,
    /// The parameter cannot be modulated. VST 3 and Audio Unit parameters never can.
    NotModulatable,
    /// It is a note, sent as a MIDI message. Use [`Event::NoteOn`](crate::Event::NoteOn) and
    /// [`Event::NoteOff`](crate::Event::NoteOff).
    NoteAsMidi,
    /// The port does not accept this kind of event. `Processor::push_event` lists what each kind of
    /// port accepts.
    UnsupportedEvent,
    /// The value of a note expression is too large: a volume above 4, or a tuning of more than 120
    /// semitones.
    OutOfRange,
    /// No plugin takes it now.
    NoPlugin,
}

impl PushErrorKind {
    fn reason(self) -> &'static str {
        match self {
            PushErrorKind::Full => "push: the block's list is full",
            PushErrorKind::Unsorted => "push: the offset is before the last one pushed",
            PushErrorKind::PastBlock => "push: the offset is past the largest block",
            PushErrorKind::NoSuchPort => "push: the plugin has no such event input port",
            PushErrorKind::NoSuchChannel => "push: the port has no such channel",
            PushErrorKind::NoSuchParam => "push: the plugin has no such parameter",
            PushErrorKind::ReadOnly => "push: the parameter is read-only",
            PushErrorKind::InvalidRange => "push: the parameter is declared with an invalid range",
            PushErrorKind::NotAutomatable => "push: the parameter is not automatable",
            PushErrorKind::NotModulatable => "push: the parameter is not modulatable",
            PushErrorKind::NoteAsMidi => "push: a note is pushed as a note, not as a MIDI message",
            PushErrorKind::UnsupportedEvent => "push: this event is not delivered to this port",
            PushErrorKind::OutOfRange => "push: the expression's value is out of range",
            PushErrorKind::NoPlugin => "push: no plugin takes it now",
        }
    }
}

impl PushErrorKind {
    /// The [`ErrorKind`] a refusal is as an [`Error`] or a [`ProcessError`].
    fn error_kind(self) -> ErrorKind {
        match self {
            PushErrorKind::Full => ErrorKind::Busy,
            PushErrorKind::Unsorted
            | PushErrorKind::PastBlock
            | PushErrorKind::NoteAsMidi
            | PushErrorKind::OutOfRange => ErrorKind::InvalidInput,
            PushErrorKind::NoPlugin => ErrorKind::Gone,
            PushErrorKind::NoSuchPort
            | PushErrorKind::NoSuchChannel
            | PushErrorKind::NoSuchParam => ErrorKind::NotFound,
            PushErrorKind::ReadOnly => ErrorKind::Refused,
            PushErrorKind::InvalidRange => ErrorKind::Malformed,
            PushErrorKind::NotAutomatable
            | PushErrorKind::NotModulatable
            | PushErrorKind::UnsupportedEvent => ErrorKind::Unsupported,
        }
    }
}

/// An event or a parameter change that was refused. It holds what you pushed, so nothing is lost.
///
/// With `?`, it turns into a [`ProcessError`] or an [`Error`], and what you pushed is dropped. Its
/// kind is:
///
/// | [`PushErrorKind`] | [`ErrorKind`] |
/// |---|---|
/// | `Full` | `Busy` |
/// | `Unsorted`, `PastBlock`, `NoteAsMidi`, `OutOfRange` | `InvalidInput` |
/// | `NoSuchPort`, `NoSuchChannel`, `NoSuchParam` | `NotFound` |
/// | `ReadOnly` | `Refused` |
/// | `InvalidRange` | `Malformed` |
/// | `NotAutomatable`, `NotModulatable`, `UnsupportedEvent` | `Unsupported` |
///
/// The conversion to a [`ProcessError`] does not allocate or free, so it is safe on the audio
/// thread for an item that owns no memory, as none of the items a processor takes does. The one to
/// an [`Error`] allocates.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{ErrorKind, ProcessError, PushError, PushErrorKind};
///
/// fn push() -> Result<(), PushError<u8>> {
///     Err(PushError::new(PushErrorKind::Full, 7))
/// }
///
/// fn audio_callback() -> Result<(), ProcessError> {
///     push()?;
///     Ok(())
/// }
/// assert_eq!(audio_callback().unwrap_err().kind(), ErrorKind::Busy);
///
/// // Take back what was refused, to push it with the next block.
/// assert_eq!(push().unwrap_err().into_inner(), 7);
/// ```
pub struct PushError<T> {
    kind: PushErrorKind,
    item: T,
}

impl<T> PushError<T> {
    /// Creates an error that holds `item`.
    ///
    /// See [`PushError`] for an example.
    pub fn new(kind: PushErrorKind, item: T) -> PushError<T> {
        PushError { kind, item }
    }

    /// Returns why it was refused.
    #[must_use]
    pub fn kind(&self) -> PushErrorKind {
        self.kind
    }

    /// Returns what you pushed.
    ///
    /// See [`PushError`] for an example.
    pub fn into_inner(self) -> T {
        self.item
    }
}

impl<T: fmt::Debug> fmt::Debug for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushError")
            .field("kind", &self.kind)
            .field("item", &self.item)
            .finish()
    }
}

impl<T> fmt::Display for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.reason())
    }
}

impl<T: fmt::Debug> std::error::Error for PushError<T> {}

/// Drops what was refused (`?` in a function that returns [`ProcessError`], as an audio callback
/// does).
impl<T> From<PushError<T>> for ProcessError {
    fn from(refused: PushError<T>) -> ProcessError {
        ProcessError::new(refused.kind.error_kind(), refused.kind.reason())
    }
}

/// Drops what was refused (`?` in a function that returns [`Error`]).
impl<T> From<PushError<T>> for Error {
    fn from(refused: PushError<T>) -> Error {
        Error::new(refused.kind.error_kind(), refused.kind.reason())
    }
}
