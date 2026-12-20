//! The crash sentinel: what an attempt was doing, on disk, so a crash of the process that ran plugin code, or of the
//! app that waited for it, is read on the next start.
//!
//! # The directory
//!
//! One directory holds the files of every attempt, named by the attempt's 32 lowercase hex digits, never a process
//! id, so containers sharing a home cannot collide. All values are [`wire`](crate::WireError) frames, no key=value
//! text, so a path with a newline in it injects nothing. A directory and its cache are one unit per app profile:
//! two instances sharing the directory but not the cache would adopt each other's rows into the wrong file.
//!
//! | File | Holds | Written by |
//! |---|---|---|
//! | `<id>.input` | the [`Attempt`](crate::Attempt): the file as read before it started, its time, lane and limit | the party that picks the id, once |
//! | `<id>.lock` | nothing; held locked by the process that runs plugin code, until it exits | [`SentinelDir::lock`] |
//! | `<id>.state` | one byte, the [`Phase`](crate::Phase): `1` loading, `2` unloading, `3` abandoned, `4` expired | the holder |
//! | `<id>.result` | the child's [`Finding`](crate::Finding), renamed into place after it is synced | the holder |
//! | `<id>.cancel` | nothing: the parent's marker that it gave up on the attempt | [`SentinelDir::mark_cancelled`] |
//!
//! The first frame bytes are `tpw\0`, the build id (8 bytes), the layout version (1 byte), the payload length (4 bytes,
//! little endian) and the payload.
//!
//! A lock is published only once it is held: it is created and locked in `tmp/`, then renamed in, so a `.lock` that is
//! visible is always locked while its holder lives. It is a whole-file advisory lock (`flock` on Unix, `LockFileEx`
//! on Windows), held on the open file, so it survives the file being renamed and the other files being replaced.
//! The directory must be on a local file system: [`SentinelDir::open`] proves that locks conflict there.
//!
//! A file that is replaced (the state, the result) is written to a temporary file beside it, synced, and renamed
//! over it. A phase never goes back, and a result beside any state is adopted: the result wins.
//!
//! Files are deleted in this order: result, state, cancel, input, and the lock last, so a crash in the middle of the
//! deletion leaves a lock that the next [`recover`] finishes.

mod dir;
mod files;
mod holder;
mod pending;
mod recover;

pub use dir::{OpenError, SentinelDir};
pub use holder::{PhaseWriter, Sentinel};
pub use pending::Pending;
pub use recover::{Recovered, Unreadable, UnreadableKind, recover};
