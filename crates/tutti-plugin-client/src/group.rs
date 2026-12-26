//! The server's process with everything it starts: a process group (unix) or a job object
//! (Windows).
//!
//! Each system's file has the same items:
//!
//! - `Group::spawn` starts the server in a group of its own, so that a Ctrl-C in the app's terminal
//!   does not reach it, and gives its [`Leader`]. On Windows it opens no console.
//! - `Group::kill` kills the server and what it started, without waiting for them to end. It may
//!   run while another thread is in `Group::wait`, and does nothing once that has returned.
//! - `Group::wait` blocks until the server has exited, kills what it left behind and gives its
//!   status.
//! - `Leader` is the server's own process: `child`, `id` and `take_stdin`.
//!
//! On Windows the job ends its processes when its last handle closes, also when that is because the
//! app's process ended. On unix a drop ends nothing.

#[cfg_attr(unix, path = "group/unix.rs")]
#[cfg_attr(windows, path = "group/windows.rs")]
mod os;

pub(crate) use os::{Group, Leader};
