use tutti_clap::{Entry, Host as Binding, Inactive, Plugin};
use tutti_plugin_db::{ClapId, PluginFile};
use tutti_plugin_types::{Error, ErrorKind};
use tutti_rt_main_thread::MainThreadMarker;

use crate::Host;
use crate::error_map;

/// Opens the library, makes the binding's host and creates the plugin `id` of the library's factory.
///
/// The plugin keeps the library loaded; the entry is let go of on return.
pub(crate) fn load(
    main: MainThreadMarker,
    file: &PluginFile,
    id: &ClapId,
    host: &Host,
) -> Result<Plugin<Inactive>, Error> {
    let call = "load";
    let mut binding = Binding::new(main, host.name(), host.version()).map_err(|e| {
        error_map::clap(
            format!("{call}: the host could not be described to the plugin"),
            e,
        )
    })?;
    if let Some(wake) = host.wake() {
        binding = binding.with_notify(move |_| wake());
    }
    let entry = Entry::open(&file.load_path)
        .map_err(|e| error_map::clap(format!("{call}: the library could not be opened"), e))?;
    let factory = entry.plugin_factory().ok_or_else(|| {
        Error::new(
            ErrorKind::NotFound,
            format!("{call}: the library has no plugin factory"),
        )
    })?;
    // CLAP's `create_plugin` answers null for an id it does not have and for a plugin that declined, so the factory's
    // own list says which: an id the factory does not list is `NotFound`.
    if !factory
        .descriptors()
        .any(|d| d.is_ok_and(|d| d.id == id.as_str()))
    {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!("{call}: the library has no plugin with the id {id}"),
        ));
    }
    factory
        .create_plugin(&binding, id.as_str(), None)
        .map_err(|e| {
            error_map::clap(
                format!("{call}: the CLAP plugin `{id}` could not be created"),
                e,
            )
        })
}
