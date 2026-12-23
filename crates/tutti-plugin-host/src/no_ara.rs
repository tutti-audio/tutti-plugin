//! What the host asks of ARA in a build without it.

/// As with ARA: no plugin can read.
pub(crate) fn thread_realtime_reads() -> u64 {
    0
}
