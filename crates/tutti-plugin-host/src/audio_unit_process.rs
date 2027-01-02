/// Which process an Audio Unit is to run in, for [`Plugin::load_in`](crate::Plugin::load_in).
///
/// It is about Audio Units alone: a plugin of another format is loaded in your process whatever
/// this says.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_host::{AudioUnitProcess, ErrorKind, Host, MainThreadMarker, Plugin};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
/// let host = Host::new("my app", "1.0");
/// let id: tutti_plugin_host::tutti_plugin_db::PluginId = "au:aufx/dely/appl".parse()?;
/// // The answer comes once the main thread's run loop has turned.
/// let _reply = Plugin::load_in(id, &host, AudioUnitProcess::Separate, main_thread);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AudioUnitProcess {
    /// The system chooses: usually your process for a version 2 unit, and its extension's for a
    /// version 3 unit.
    #[default]
    SystemDefault,
    /// A process other than yours renders the unit. If the system loads it in your process all
    /// the same, the load fails with
    /// [`LoadedInProcess`](crate::ErrorKind::LoadedInProcess).
    ///
    /// A unit in another process differs from one in yours, as listed in
    /// [`limits`](crate::limits), also when the system put it there for
    /// [`SystemDefault`](Self::SystemDefault).
    Separate,
}
