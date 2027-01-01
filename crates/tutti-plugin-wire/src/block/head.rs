//! A reply's head, and what follows it of the plugin's output.

use tutti_plugin_types::{ErrorKind, Output, ProcessError, ProcessStatus, ProcessorCounts};
use tutti_units::Losses;

use super::bytes::{Get, Put};
use super::events::put_out_event;
use super::put_point;

/// What a reply says besides what the plugin wrote.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Head {
    pub failure: Option<ProcessError>,
    /// What the plugin answered to the block; `None` for a flush and a request that failed.
    pub status: Option<ProcessStatus>,
    /// Whether no value given to the processor still waits for the plugin.
    pub settled: bool,
    /// The plugin had every value given up to this mark when it ran the request, or 0 where that
    /// cannot be said.
    pub mark: u64,
    /// The server's processor's counts, cumulative.
    pub counts: ProcessorCounts,
    /// What the server's `Output` has lost, cumulative.
    pub lost: Losses,
}

pub(super) const KINDS: [ErrorKind; 13] = [
    ErrorKind::Refused,
    ErrorKind::Malformed,
    ErrorKind::Incompatible,
    ErrorKind::NotFound,
    ErrorKind::Unsupported,
    ErrorKind::InvalidInput,
    ErrorKind::Busy,
    ErrorKind::Gone,
    ErrorKind::WrongThread,
    ErrorKind::Panicked,
    ErrorKind::Io,
    ErrorKind::OutOfMemory,
    ErrorKind::TimedOut,
];

impl Head {
    pub fn put(&self, put: &mut Put<'_>) {
        match &self.failure {
            None => put.u8(0),
            Some(failure) => {
                let code = KINDS.iter().position(|&kind| kind == failure.kind());
                // A kind added since is told as the plugin's refusal.
                put.u8(u8::try_from(code.map_or(1, |code| code + 1)).unwrap_or(1));
                put.text(failure.reason());
                put.text(failure.source_text().unwrap_or_default());
            }
        }
        put.u8(match self.status {
            None => 0,
            Some(ProcessStatus::ContinueIfNotQuiet) => 2,
            Some(ProcessStatus::Tail) => 3,
            Some(ProcessStatus::Sleep) => 4,
            // `Continue`, and one added since: processing on is never wrong.
            Some(_) => 1,
        });
        put.u8(u8::from(self.settled));
        put.u64(self.mark);
        let counts = &self.counts;
        for losses in [
            counts.blocks_lost,
            counts.output_lost,
            counts.input_events_lost,
            counts.input_params_lost,
            self.lost,
        ] {
            put.losses(losses);
        }
        for n in [
            counts.notes_untracked,
            counts.notes_as_midi,
            counts.panics,
            counts.ara_reads_refused,
        ] {
            put.u64(n);
        }
    }

    pub fn get(get: &mut Get<'_>) -> Option<Head> {
        let failure = match get.u8()? {
            0 => None,
            code => {
                let kind = *KINDS.get(usize::from(code) - 1)?;
                Some(ProcessError::new(kind, get.text()?).with_source(get.text()?))
            }
        };
        let status = match get.u8()? {
            0 => None,
            1 => Some(ProcessStatus::Continue),
            2 => Some(ProcessStatus::ContinueIfNotQuiet),
            3 => Some(ProcessStatus::Tail),
            4 => Some(ProcessStatus::Sleep),
            _ => return None,
        };
        let settled = get.u8()? != 0;
        let mark = get.u64()?;
        let mut counts = ProcessorCounts::default();
        counts.blocks_lost = get.losses()?;
        counts.output_lost = get.losses()?;
        counts.input_events_lost = get.losses()?;
        counts.input_params_lost = get.losses()?;
        let lost = get.losses()?;
        counts.notes_untracked = get.u64()?;
        counts.notes_as_midi = get.u64()?;
        counts.panics = get.u64()?;
        counts.ara_reads_refused = get.u64()?;
        Some(Head {
            failure,
            status,
            settled,
            mark,
            counts,
            lost,
        })
    }
}

/// Writes what the plugin wrote, as `out` has it.
pub fn put_output(put: &mut Put<'_>, out: &Output) {
    put.count(out.events().len());
    for event in out.events() {
        put_out_event(put, event.offset, &event.value);
    }
    put.count(out.params().len());
    for change in out.params() {
        put_point(put, change.offset, change.value);
    }
}
