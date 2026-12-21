//! The recorder: what the host sent, kept in the order it arrived and written into the state.

use crate::transcript::{CAPACITY, Kind, Record};

/// A bounded list of records, allocated once so recording never allocates: a record past [`CAPACITY`] is counted.
#[derive(Debug)]
pub(crate) struct Recorder {
    records: Vec<Record>,
    dropped: u32,
}

impl Recorder {
    pub(crate) fn new() -> Recorder {
        Recorder {
            records: Vec::with_capacity(CAPACITY),
            dropped: 0,
        }
    }

    /// Notes one thing the host did.
    pub(crate) fn note(&mut self, kind: Kind, id: u32, value: f64) {
        if self.records.len() < CAPACITY {
            self.records.push(Record { kind, id, value });
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    pub(crate) fn records(&self) -> &[Record] {
        &self.records
    }

    pub(crate) fn dropped(&self) -> u32 {
        self.dropped
    }
}
