//! The app's audio, between a server and its client: what goes through an exchange in which the
//! server asks and a thread of the client's answers.
//!
//! A request is a [`Request`] in `postcard`. A reply is a [`Tag`] in its first byte and, from byte
//! [`HEADER`], what the tag says: the samples of a read, planar, channel after channel, or the
//! app's error in `postcard`.

use serde::{Deserialize, Serialize};
use tutti_ara::tutti_buffers::ChannelCount;
use tutti_ara::{AudioSourceId, ReaderFormat};
use tutti_ipc_exchange::{Layout, LayoutError};

/// The most bytes of samples one reply carries; a longer read is made in parts.
///
/// A plugin reads in buffers of some thousands of frames: 65,536 stereo frames of 32 bits fit in
/// half of this, and the most channels a reader can have (255, at 64 bits) still get 514 frames a
/// part. An exchange's memory is a little more than twice it.
pub const DATA: usize = 1 << 20;

/// Where a reply's data starts.
pub const HEADER: usize = 8;

/// The longest request.
pub const REQUEST: usize = 128;

/// The slots of an exchange: one request is out at a time.
const DEPTH: usize = 2;

/// The layout both ends build an exchange with.
///
/// # Errors
///
/// None for these sizes, as the exchange's limits stand.
pub fn layout() -> Result<Layout, LayoutError> {
    Layout::new(REQUEST, HEADER + DATA, DEPTH)
}

/// What the server asks of the app. It numbers the readers.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// `AudioAccess::open`; the reader is `reader` from here on.
    Open {
        reader: u64,
        source: AudioSourceId,
        format: ReaderFormat,
    },
    /// `AudioReader::read` of `frames` frames from `position`, at the width and channel count of
    /// the reader. No more than [`most_frames`] of them.
    Read {
        reader: u64,
        position: i64,
        frames: u32,
    },
    /// Drops the reader. The reply is sent when it is dropped.
    Close { reader: u64 },
}

/// How a reply starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    /// Done: after [`Request::Read`], the samples follow.
    Done = 0,
    /// The app's error follows.
    Failed = 1,
    /// The app's code panicked.
    Panicked = 2,
}

impl Tag {
    /// The tag a reply's first byte says.
    pub fn read(byte: u8) -> Option<Tag> {
        [Tag::Done, Tag::Failed, Tag::Panicked]
            .into_iter()
            .find(|&tag| tag as u8 == byte)
    }
}

/// The bytes of one frame.
pub fn frame_bytes(channels: ChannelCount, is_64_bit: bool) -> usize {
    let width = if is_64_bit { 8 } else { 4 };
    channels.count().saturating_mul(width)
}

/// The most frames one read of this shape asks for: as many as [`DATA`] takes, and any number with
/// no channels.
pub fn most_frames(channels: ChannelCount, is_64_bit: bool) -> usize {
    DATA.checked_div(frame_bytes(channels, is_64_bit))
        .unwrap_or(u32::MAX as usize)
}
