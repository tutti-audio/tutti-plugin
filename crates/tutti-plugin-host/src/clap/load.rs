use std::path::Path;

use tutti_clap::{
    AudioPortsRescan, Entry, Host as Binding, HostExtensions, Inactive, NoteDialects, Plugin,
};
use tutti_plugin_db::{ClapId, PluginId};
use tutti_plugin_types::{Error, ErrorKind};
use tutti_rt_main_thread::MainThreadMarker;

use crate::clap::Requests;
use crate::clap::error_map;
use crate::clap::menu;
use crate::editor::ResizeAnswer;
use crate::format::only;
use crate::menu::Menus;
use tutti_plugin_types::Host;

/// Opens the library, makes the binding's host and creates the plugin `id` of the library's
/// factory.
///
/// The plugin keeps the library loaded; the entry is let go of on return.
pub(crate) fn load(
    main: MainThreadMarker,
    path: &Path,
    id: Option<&ClapId>,
    host: &Host,
    resize: ResizeAnswer,
    menus: Menus,
) -> Result<Plugin<Inactive>, Error> {
    let call = "load";
    let mut binding = Binding::new(main, host.name(), host.version()).map_err(|e| {
        error_map::clap(
            format!("{call}: the host could not be described to the plugin"),
            e,
        )
    })?;
    // What `Controller::take_notices` returns: a plugin is answered null for what is not offered, and tells nothing.
    binding = binding
        .with_extensions(
            HostExtensions::PARAMS
                | HostExtensions::LATENCY
                | HostExtensions::TAIL
                | HostExtensions::STATE
                // The track the app sets, which the plugin reads.
                | HostExtensions::TRACK_INFO
                | HostExtensions::NOTE_NAME
                | HostExtensions::REMOTE_CONTROLS
                // How a preset load went, the app's or one the user chose in the plugin's window.
                | HostExtensions::PRESET_LOAD
                // The run loop's; the descriptors are unix only, and the binding offers nothing of them elsewhere.
                | HostExtensions::TIMER_SUPPORT
                | HostExtensions::POSIX_FD_SUPPORT,
        )
        .with_audio_ports(AudioPortsRescan::all())
        .with_note_ports(NoteDialects::CLAP | NoteDialects::MIDI);
    binding = binding
        .with_gui(Requests { resize })
        // The app shows the menus the plugin asks for, and lists none of its own.
        .with_context_menu(menu::Requests {
            menus,
            notify: host.notify(),
        });
    if let Some(notify) = host.notify() {
        binding = binding.with_notify(move |_| notify());
    }
    let entry = Entry::open(path)
        .map_err(|e| error_map::clap(format!("{call}: the library could not be opened"), e))?;
    let factory = entry.plugin_factory().ok_or_else(|| {
        Error::new(
            ErrorKind::NotFound,
            format!("{call}: the library has no plugin factory"),
        )
    })?;
    let id = match id {
        Some(id) => id.as_str().to_owned(),
        // One the plugin describes badly cannot be created either.
        None => only(
            factory
                .descriptors()
                .flatten()
                .map(|plugin| plugin.id)
                .collect(),
            |id| ClapId::new(id).map(PluginId::Clap),
        )?,
    };
    let plugin = factory.create_plugin(&binding, &id).map_err(|e| {
        error_map::clap(
            format!("{call}: the CLAP plugin `{id}` could not be created"),
            e,
        )
    })?;
    // The plugin describes itself again once it is made, and may do that badly.
    if ClapId::new(plugin.descriptor().id.as_str()).is_none() {
        return Err(Error::new(
            ErrorKind::Malformed,
            format!("{call}: the CLAP plugin `{id}` gives itself no usable id"),
        ));
    }
    Ok(plugin)
}
