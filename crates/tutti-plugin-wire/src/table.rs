//! The [`TurnTable`] of an activation, in memory that its client creates and its server opens:
//! the counter's cell first, then one per parameter in id order.

use std::sync::Arc;

use tutti_ipc_channel::OwnedHandle;
use tutti_ipc_shm::{Format, Region, SharedU64};
use tutti_plugin_types::turn_table::{Cell, Cells, TurnTable};
use tutti_plugin_types::{Error, ErrorKind};

/// The most parameters a table is made for: a server asking for more is not believed.
pub const MOST_PARAMETERS: usize = 1 << 20;

/// The table's cells.
struct SharedCells(Box<[SharedU64]>);

impl Cells for SharedCells {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn cell(&self, index: usize) -> &Cell {
        &self.0[index]
    }
}

fn format(parameters: usize) -> Format {
    Format {
        magic: *b"tp-table",
        version: 1,
        layout: parameters as u64,
    }
}

fn failed(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::new(
        ErrorKind::Io,
        "activate: no shared memory for the plugin's parameters",
    )
    .with_source(e)
}

fn cells(region: &Region, parameters: usize) -> Result<TurnTable, Error> {
    let cells = (0..=parameters)
        .map(|index| region.atomic_u64(index * size_of::<u64>()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)?;
    Ok(TurnTable::over(Arc::new(SharedCells(
        cells.into_boxed_slice(),
    ))))
}

/// A new table of `parameters`, all at turn 0, and the handle the other process opens it with.
///
/// # Errors
///
/// The system gives no memory.
pub fn create(parameters: usize) -> Result<(TurnTable, OwnedHandle), Error> {
    let parameters = parameters.min(MOST_PARAMETERS);
    let len = (parameters + 1) * size_of::<u64>();
    let (region, handle) = Region::create(len, &format(parameters)).map_err(failed)?;
    Ok((cells(&region, parameters)?, handle.into()))
}

/// The table of `parameters` behind `handle`.
///
/// # Errors
///
/// The handle is of no such table.
pub fn open(handle: OwnedHandle, parameters: usize) -> Result<TurnTable, Error> {
    let parameters = parameters.min(MOST_PARAMETERS);
    let region = Region::open_owned(handle, &format(parameters)).map_err(failed)?;
    cells(&region, parameters)
}
