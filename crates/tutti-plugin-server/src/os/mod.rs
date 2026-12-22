//! What differs between the operating systems.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::realtime;
#[cfg(windows)]
pub(crate) use windows::realtime;
