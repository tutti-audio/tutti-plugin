//! Nothing to ask once the system has refused.

pub(crate) use thread_priority::Error;

pub(super) fn ask(refused: Error, _priority: u8) -> Result<(), Error> {
    Err(refused)
}
