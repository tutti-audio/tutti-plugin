use tutti_plugin_db::{ClassUid, PluginFile};
use tutti_plugin_types::Error;
use tutti_rt_main_thread::MainThreadMarker;
use tutti_vst3::{ClassId, Host as Binding, HostExtensions, Inactive, Module, Plugin};

use crate::Host;
use crate::editor::Resize;
use crate::error_map;
use crate::vst3::Requests;

/// Opens the module, makes the binding's host and creates the effect class `uid` of the module's factory.
///
/// A VST 3 plugin is two classes (the processor and its controller): `uid` is the processor's, the "Audio Module
/// Class", and the binding creates the controller itself. The plugin keeps the module loaded.
pub(crate) fn load(
    main: MainThreadMarker,
    file: &PluginFile,
    uid: &ClassUid,
    host: &Host,
    resize: Resize,
) -> Result<Plugin<Inactive>, Error> {
    let call = "load";
    // The db holds the id as it is printed, in Steinberg's order, on every OS.
    let class = ClassId::from_be_bytes(*uid.as_bytes());
    let mut binding = Binding::new(main, host.name()).map_err(|e| {
        error_map::vst3(
            format!("{call}: the host could not be described to the plugin"),
            e,
        )
    })?;
    // `IComponentHandler2` is where a plugin says its state changed (`setDirty`); `IRunLoop`, which the SDK has on
    // Linux alone, is where it registers its timers and descriptors.
    binding =
        binding.with_extensions(HostExtensions::COMPONENT_HANDLER_2 | HostExtensions::RUN_LOOP);
    binding = binding.with_gui(Requests { resize });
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
