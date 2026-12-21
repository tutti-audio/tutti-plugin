use tutti_plugin_db::{ClassUid, PluginFile};
use tutti_plugin_types::{Error, ErrorKind};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_vst3::{ClassId, Host as Binding, Inactive, Module, Plugin};

use crate::Host;
use crate::error_map;

/// Opens the module, makes the binding's host and creates the effect class `uid` of the module's factory.
///
/// A VST 3 plugin is two classes (the processor and its controller): `uid` is the processor's, the "Audio Module
/// Class", and the binding creates the controller itself. The plugin keeps the module loaded.
pub(crate) fn load(
    main: MainThreadMarker,
    file: &PluginFile,
    uid: &ClassUid,
    host: &Host,
) -> Result<Plugin<Inactive>, Error> {
    let call = "load";
    // The db's text and the binding's `Display` are the same 32 digits in Steinberg's order, on every OS.
    let class: ClassId = uid.to_string().parse().map_err(|e| {
        Error::new(
            ErrorKind::InvalidInput,
            format!("{call}: the class id {uid} is not a VST 3 class id"),
        )
        .with_source(e)
    })?;
    let mut binding = Binding::new(main, host.name()).map_err(|e| {
        error_map::vst3(
            format!("{call}: the host could not be described to the plugin"),
            e,
        )
    })?;
    if let Some(wake) = host.wake() {
        binding = binding.with_notify(move |_| wake());
    }
    let module = Module::open(main, &file.load_path)
        .map_err(|e| error_map::vst3(format!("{call}: the module could not be opened"), e))?;
    module
        .factory(main)
        .create_plugin(&class, &binding, None)
        .map_err(|e| {
            error_map::vst3(
                format!("{call}: the VST 3 plugin {uid} could not be created"),
                e,
            )
        })
}
