//! The crash sentinel: what an attempt was doing, on disk, so a crash of the process that ran plugin code, or of the
//! app that waited for it, is read on the next start.
//!
//! # The directory
//!
//! One directory holds the files of every attempt, named by the attempt's 32 lowercase hex digits, never a process
//! id, so containers sharing a home cannot collide. All values are [`FrameError`](crate::FrameError) frames, no key=value
//! text, so a path with a newline in it injects nothing. A directory and its cache are one unit per app profile:
//! two instances sharing the directory but not the cache would adopt each other's records into the wrong file.
//!
//! | File | Holds | Written by |
//! |---|---|---|
//! | `<id>.input` | the [`Attempt`](crate::Attempt): the file as read before it started, its time, whether it ran alone, and its limit | the party that picks the id, once |
//! | `<id>.lock` | nothing; held locked by the process that runs plugin code, until it exits | [`SentinelDir::lock`] |
//! | `<id>.state` | one byte, the [`Phase`](crate::Phase): `1` loading, `2` unloading, `3` abandoned, `4` expired | the holder |
//! | `<id>.result` | the child's description (`Result<Contents, `[`DescribeError`](crate::DescribeError)`>`), renamed into place after it is synced | the holder |
//! | `<id>.cancel` | nothing: the parent's marker that it gave up on the attempt | [`SentinelDir::mark_cancelled`] |
//! | `<id>.exit` | how the process ended, unless it ended as it should: five bytes | the parent that waited, [`SentinelDir::record_child_exit`] |
//!
//! The first frame bytes are `tpw\0`, the build id (8 bytes), the layout version (1 byte), the payload length (4 bytes,
//! little endian) and the payload.
//!
//! A lock is published only once it is held: it is created and locked in `tmp/`, then hard linked in (a link refuses
//! a name that exists, where a rename would replace another holder's lock), so a `.lock` that is visible is always
//! locked while its holder lives. A name left in `tmp/` is swept as an orphan. It is a whole-file advisory lock (`flock` on Unix, `LockFileEx`
//! on Windows), held on the open file, so it survives the file being linked and the other files being replaced.
//! The directory must be on a local file system: [`SentinelDir::open`] proves that locks conflict there.
//!
//! A file that is replaced (the state, the result) is written to a temporary file beside it, synced, and renamed
//! over it; on Unix the directory is synced after a file is replaced in it and after an attempt's files are deleted,
//! and on Windows NTFS journals its metadata, so nothing is needed. Making the input and the lock does not sync the
//! directory: writing the `loading` state after them does, so all three are on disk before plugin code runs. On
//! Windows a create or a rename that an antivirus scanner or an indexer refuses for a moment is tried again for at
//! most 400 ms, and then fails with that error. A phase never goes back, and a result beside any state is adopted: the
//! result wins.
//!
//! After a power cut the files that reached the disk are read: an attempt whose `loading` state did not reach it reads
//! as never started, one whose state did as interrupted. The first blames nobody and the second is only a suspect.
//!
//! Files are deleted in this order: input, result, state, cancel, exit, and the lock last, and only if the rest went. A
//! lock that is free with no input beside it is a deletion that was cut short after the record was saved, so the next
//! [`recover`](fn@recover) finishes it without folding anything.

mod dir;
mod files;
mod frame;
mod holder;
mod pending;
mod recover;

#[cfg(test)]
mod tests;

pub(crate) use dir::SentinelDir;
pub(crate) use holder::{PhaseWriter, Sentinel};
pub(crate) use pending::Pending;
pub(crate) use recover::{UnreadableKind, recover};
// Named by the tests alone.
#[cfg(test)]
pub(crate) use dir::OpenError;
#[cfg(test)]
pub(crate) use recover::{Recovered, Unreadable};
