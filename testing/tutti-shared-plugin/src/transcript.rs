//! The state blob the plugin saves, read: its one definition, owned by the plugin that writes it, so the
//! contract parses what a host did with no code of its own for the layout.
//!
//! The blob is little-endian: [`MAGIC`], the script word (`u32`), the six parameter values (`f64`, normalized, in
//! id order), the count of records the plugin had no room for (`u32`), the record count (`u32`), and the records,
//! each a kind byte, an id (`u32`) and a value (`f64`). Restoring it sets the script word and the values and
//! imports nothing else: a restored plugin starts its own transcript.

use std::fmt;

/// The blob's first four bytes.
pub const MAGIC: [u8; 4] = *b"TSP1";
/// The most records one transcript holds; a later one is counted in [`Saved::dropped`].
pub const CAPACITY: usize = 1024;
/// How many parameter values the blob holds.
pub const VALUES: usize = 6;

const RECORD_SIZE: usize = 13;
const HEAD_SIZE: usize = 4 + 4 + VALUES * 8 + 4 + 4;

/// What the host did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// The plugin was initialized (CLAP `init`, VST 3 `IPluginBase::initialize`).
    Init,
    /// Activated: in CLAP the `id` is the largest block and the `value` the sample rate; in VST 3 (`setActive(true)`,
    /// which carries neither) both are 0 and the block and rate are the [`Kind::Setup`] before it.
    Activate,
    /// Deactivated.
    Deactivate,
    /// Processing started.
    StartProcessing,
    /// Processing stopped.
    StopProcessing,
    /// The plugin was reset.
    Reset,
    /// A state was restored: the `id` is its length in bytes.
    Restore,
    /// An audio port was switched: the `id` is the port's index, plus 65536 for an output; the `value` is 1 for
    /// active and 0 for inactive.
    PortActive,
    /// VST 3 `setupProcessing`: the `id` is the largest block, the `value` the sample rate.
    Setup,
    /// VST 3 `IEditController::setComponentState`: the `id` is the stream's length in bytes.
    ComponentState,
    /// VST 3 `IConnectionPoint::connect`.
    Connect,
    /// CLAP `activate`'s smallest block, the `id`, recorded just before the [`Kind::Activate`] it came with.
    MinBlock,
    /// An event bus was switched (VST 3 `activateBus` of an event bus): the `id` is the bus's index, plus 65536 for an
    /// output; the `value` is 1 for active and 0 for inactive.
    EventBusActive,
}

const KINDS: [Kind; 13] = [
    Kind::Init,
    Kind::Activate,
    Kind::Deactivate,
    Kind::StartProcessing,
    Kind::StopProcessing,
    Kind::Reset,
    Kind::Restore,
    Kind::PortActive,
    Kind::Setup,
    Kind::ComponentState,
    Kind::Connect,
    Kind::MinBlock,
    Kind::EventBusActive,
];

impl Kind {
    pub(crate) fn code(self) -> u8 {
        KINDS.iter().position(|k| *k == self).map_or(0, |i| i as u8)
    }

    /// The kind a code names, or `None` for a code no kind has.
    #[must_use]
    pub fn from_code(code: u32) -> Option<Kind> {
        KINDS.get(usize::try_from(code).ok()?).copied()
    }
}

/// One thing the host did, as the plugin received it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Record {
    /// What it was.
    pub kind: Kind,
    /// Its integer argument, per [`Kind`].
    pub id: u32,
    /// Its real argument, per [`Kind`].
    pub value: f64,
}

/// A saved state, parsed.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    /// The script word.
    pub word: u32,
    /// The parameter values, normalized, in id order.
    pub values: [f64; VALUES],
    /// How many records did not fit in [`CAPACITY`].
    pub dropped: u32,
    /// The records, in the order the host's calls arrived.
    pub records: Vec<Record>,
}

impl Saved {
    /// The records of one kind, in order.
    pub fn of(&self, kind: Kind) -> impl Iterator<Item = &Record> {
        self.records.iter().filter(move |r| r.kind == kind)
    }
}

/// Why a blob is not a state of this plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// The first four bytes are not [`MAGIC`].
    BadMagic,
    /// The blob ends before its counts say.
    Truncated,
    /// Bytes follow the last record.
    TrailingBytes,
    /// A record names a kind this version does not know.
    UnknownKind(u8),
    /// More records than [`CAPACITY`].
    TooManyRecords(u32),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::BadMagic => f.write_str("not a tutti-shared-plugin state: bad magic"),
            ParseError::Truncated => f.write_str("the state ends before its counts say"),
            ParseError::TrailingBytes => f.write_str("bytes follow the last record"),
            ParseError::UnknownKind(k) => write!(f, "unknown record kind {k}"),
            ParseError::TooManyRecords(n) => {
                write!(f, "{n} records, more than the {CAPACITY} the plugin holds")
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses a saved state.
///
/// # Errors
///
/// A [`ParseError`] names what makes the blob not a state of this plugin.
#[allow(
    clippy::missing_panics_doc,
    reason = "every slice is bounds-checked against the head size above"
)]
pub fn parse(bytes: &[u8]) -> Result<Saved, ParseError> {
    if bytes.len() < 4 {
        return Err(ParseError::Truncated);
    }
    if bytes[..4] != MAGIC {
        return Err(ParseError::BadMagic);
    }
    if bytes.len() < HEAD_SIZE {
        return Err(ParseError::Truncated);
    }
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
    let mut values = [0.0; VALUES];
    for (i, v) in values.iter_mut().enumerate() {
        *v = f64_at(8 + i * 8);
    }
    let dropped = u32_at(HEAD_SIZE - 8);
    let count = u32_at(HEAD_SIZE - 4);
    if count as usize > CAPACITY {
        return Err(ParseError::TooManyRecords(count));
    }
    let body = &bytes[HEAD_SIZE..];
    let need = count as usize * RECORD_SIZE;
    if body.len() < need {
        return Err(ParseError::Truncated);
    }
    if body.len() > need {
        return Err(ParseError::TrailingBytes);
    }
    let mut records = Vec::with_capacity(count as usize);
    for chunk in body.as_chunks::<RECORD_SIZE>().0 {
        let kind = *KINDS
            .get(usize::from(chunk[0]))
            .ok_or(ParseError::UnknownKind(chunk[0]))?;
        records.push(Record {
            kind,
            id: u32::from_le_bytes(chunk[1..5].try_into().expect("four bytes")),
            value: f64::from_le_bytes(chunk[5..13].try_into().expect("eight bytes")),
        });
    }
    Ok(Saved {
        word: u32_at(4),
        values,
        dropped,
        records,
    })
}

/// Writes a state: the inverse of [`parse`], for the plugin and for a test that builds a blob to restore.
///
/// # Panics
///
/// When `saved` holds more than [`CAPACITY`] records.
#[must_use]
pub fn encode(saved: &Saved) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEAD_SIZE + saved.records.len() * RECORD_SIZE);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&saved.word.to_le_bytes());
    for v in saved.values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&saved.dropped.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(saved.records.len())
            .expect("at most CAPACITY")
            .to_le_bytes(),
    );
    for r in &saved.records {
        out.push(r.kind.code());
        out.extend_from_slice(&r.id.to_le_bytes());
        out.extend_from_slice(&r.value.to_le_bytes());
    }
    out
}
