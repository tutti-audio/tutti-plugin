use std::path::Path;

use tutti_plugin_db::{ClassUid, PluginId};
use tutti_plugin_types::{Error, PluginSource};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_vst3::{Category, ClassId, Host as Binding, HostExtensions, Inactive, Module, Plugin};

use crate::editor::ResizeAnswer;
use crate::format::only;
use crate::menu::Menus;
use crate::vst3::Requests;
use crate::vst3::error_map;
use crate::vst3::menu;
use tutti_plugin_types::Host;

/// The id of the class, as it is printed: Steinberg's order, on every OS.
fn plugin_id(class: &ClassId) -> PluginId {
    let uid = class
        .to_string()
        .parse()
        .expect("a class id prints as 32 hex digits");
    PluginId::Vst3(uid)
}

/// Opens the module, makes the binding's host and creates the effect class `uid` of the module's
/// factory.
///
/// A VST 3 plugin is two classes (the processor and its controller): `uid` is the processor's, the
/// "Audio Module Class", and the binding creates the controller itself. The plugin keeps the module
/// loaded.
///
/// The answer has the id the plugin was created with.
pub(crate) fn load(
    main: MainThreadMarker,
    path: &Path,
    uid: Option<&ClassUid>,
    host: &Host,
    resize: ResizeAnswer,
    menus: Menus,
) -> Result<(Plugin<Inactive>, PluginId), Error> {
    let call = "load";
    let mut binding = Binding::new(main, host.name()).map_err(|e| {
        error_map::vst3(
            format!("{call}: the host could not be described to the plugin"),
            e,
        )
    })?;
    // `IComponentHandler2` is where a plugin says its state changed (`setDirty`); `IRunLoop`, which the SDK has on
    // Linux alone, is where it registers its timers and descriptors.
    // `IUnitHandler` is where a plugin says its program lists, and so their pitch names, changed.
    binding = binding.with_extensions(
        HostExtensions::COMPONENT_HANDLER_2
            | HostExtensions::RUN_LOOP
            | HostExtensions::UNIT_HANDLER,
    );
    binding = binding
        .with_gui(Requests { resize })
        // Offers `IComponentHandler3`, whose menus the app shows.
        .with_context_menu(menu::Requests {
            menus,
            notify: host.notify(),
        });
    if let Some(notify) = host.notify() {
        binding = binding.with_notify(move |_| notify());
    }
    let module = Module::open(main, path)
        .map_err(|e| error_map::vst3(format!("{call}: the module could not be opened"), e))?;
    let factory = module.factory(main);
    let class = match uid {
        // The db holds the id as it is printed, in Steinberg's order, on every OS.
        Some(uid) => ClassId::from_be_bytes(*uid.as_bytes()),
        None => {
            let classes = factory
                .class_infos()
                .map_err(|e| error_map::vst3("load: the module's classes were not listed", e))?;
            only(
                classes
                    .flatten()
                    .filter(|class| class.category == Category::AudioEffect)
                    .map(|class| class.id)
                    .collect(),
                |id| Some(plugin_id(&id)),
            )?
        }
    };
    let id = plugin_id(&class);
    match factory.create_plugin(&binding, &class) {
        Ok(plugin) => Ok((plugin, id)),
        Err(e) => {
            let what = format!("{call}: the VST 3 plugin could not be created");
            let source = PluginSource::new(path).with_id(id);
            Err(error_map::vst3(what, e).with_plugin(&source))
        }
    }
}
