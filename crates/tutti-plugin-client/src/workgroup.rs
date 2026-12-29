//! The audio workgroup of the app's device, on macOS.

use std::sync::Arc;

use tutti_ipc_workgroup::Workgroup;
use tutti_plugin_types::{Error, ErrorKind};
use tutti_plugin_wire::Ask;

use crate::server::next_id;
use crate::{Reply, Server};

impl Server {
    /// Has the server's audio threads join the audio workgroup of your app's device, or leave it
    /// with `None`. macOS only.
    ///
    /// macOS schedules the threads of one workgroup together. Your app's audio thread is in its
    /// device's workgroup, and it waits for the server's threads in every block. If they are not in
    /// it too, macOS can run them late, and the audio drops out although the computer is not busy.
    ///
    /// Call it once after [`spawn`](Server::spawn), and again when your app changes its audio
    /// device. It is for all plugins of the server, also those you load or activate later. Each
    /// active plugin moves to the new workgroup with its next block. A plugin that renders
    /// [offline](crate::ProcessMode::Offline) does not join.
    ///
    /// If your app has several servers, call it on each, with the same `Workgroup`.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Io`]: the system did not let your app give the workgroup to another process,
    ///   which can happen to an app in a sandbox. The plugins still run, as if you had not called
    ///   this.
    /// - [`ErrorKind::Gone`]: the server has ended.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::{Server, Workgroup};
    ///
    /// /// `device` is the Core Audio id of the device your app plays on.
    /// fn play_with(server: &Server, device: u32) -> Result<(), Box<dyn std::error::Error>> {
    ///     let workgroup = Workgroup::of_device(device)?;
    ///     server
    ///         .set_workgroup(Some(&workgroup))
    ///         .wait_timeout(Duration::from_secs(10))?;
    ///     Ok(())
    /// }
    /// ```
    pub fn set_workgroup(&self, workgroup: Option<&Workgroup>) -> Reply<()> {
        match workgroup.map(Workgroup::name).transpose() {
            Ok(name) => {
                let ask = Ask::SetWorkgroup(name.map(Into::into));
                // The server's alone: the number is no plugin's.
                self.connection.ask_for(next_id(), ask)
            }
            Err(e) => {
                let error = Error::new(
                    ErrorKind::Io,
                    "set_workgroup: the workgroup could not be given to the server",
                );
                crate::reply::ready(Err(error.with_source(e)), Arc::clone(&self.connection))
            }
        }
    }
}
