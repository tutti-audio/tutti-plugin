use std::fmt;

/// Why a push was refused. The item is in the [`PushError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PushErrorKind {
    /// The block's list is at its capacity: the events at [`Capacity::events`](crate::Capacity::events),
    /// their system exclusive bytes at 64 KiB a block, the parameter changes and modulations, the MIDI messages
    /// VST 3 maps to parameters among the changes, at [`Capacity::points`](crate::Capacity::points), and for VST 3 the
    /// parameters that change in one block at 128.
    Full,
    /// The offset is before that of the last one pushed by the same call, `push_event`,
    /// `push_param` or `push_modulation`.
    Unsorted,
    /// The offset is at or past the activation's largest block.
    PastBlock,
    /// The plugin has no event input port of this index.
    NoSuchPort,
    /// The port declares no channel of this number.
    NoSuchChannel,
    /// The plugin has no parameter of this id.
    NoSuchParam,
    /// The parameter is read-only.
    ReadOnly,
    /// The parameter is declared with a range that is none (CLAP).
    NoRange,
    /// The parameter does not have [`crate::ParamFlags::MODULATABLE`], which no VST 3 parameter has.
    NotModulatable,
    /// A MIDI note on or note off: a note is an [`crate::Event::NoteOn`] or an [`crate::Event::NoteOff`], which the layer tracks.
    NoteAsMidi,
    /// The port does not take this event. A CLAP port takes note expressions and note chokes when it takes CLAP note
    /// events, and MIDI and SysEx messages when it takes MIDI. A VST 3 port takes polyphonic key pressure, and a
    /// control change, channel pressure or pitch bend that the plugin maps to a parameter on that port and channel; no
    /// program change and no note choke. A port that takes neither CLAP note events nor MIDI takes no note.
    NotDelivered,
    /// A note expression's value is past what the format carries: a volume above an amplitude of 4, or a tuning past
    /// 120 semitones either way. A volume of 0 silences a note in both formats: CLAP, whose range is open at 0
    /// (`events.h`), is given the smallest positive value.
    OutOfRange,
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
            PushErrorKind::NoRange => "push: the parameter is declared with a range that is none",
            PushErrorKind::NotModulatable => "push: the parameter is not modulatable",
            PushErrorKind::NoteAsMidi => "push: a note is pushed as a note, not as a MIDI message",
            PushErrorKind::NotDelivered => "push: this event is not delivered to this port",
            PushErrorKind::OutOfRange => "push: the expression's value is out of range",
        }
    }
}

/// A push that was refused, and the item it was given.
pub struct PushError<T> {
    kind: PushErrorKind,
    item: T,
}

impl<T> PushError<T> {
    /// The refusal of `item`.
    pub fn new(kind: PushErrorKind, item: T) -> PushError<T> {
        PushError { kind, item }
    }

    /// Why the push was refused.
    #[must_use]
    pub fn kind(&self) -> PushErrorKind {
        self.kind
    }

    /// The item, given back.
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
