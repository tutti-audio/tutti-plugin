//! Loading an Audio Unit, which the system finds by its id.

use tutti_au::{Component, ComponentId, FourCc, Host as Binding};
use tutti_plugin_db::{AuId, PluginId};
use tutti_plugin_types::{Error, ErrorKind, Host};
use tutti_rt_main_thread::MainThreadMarker;

use crate::Reply;
use crate::au::AuPlugin;
use crate::au::error_map;

/// Asks the system for the unit `id`. The answer comes while the main thread's run loop turns.
pub(crate) fn load(main: MainThreadMarker, id: AuId, host: &Host) -> Reply<AuPlugin> {
    let component = ComponentId {
        kind: FourCc::new(id.kind),
        subtype: FourCc::new(id.subtype),
        manufacturer: FourCc::new(id.manufacturer),
    };
    let Some(component) = Component::find(component) else {
        return Reply::answered(Err(Error::new(
            ErrorKind::NotFound,
            format!("load: the system has no Audio Unit `{id}`"),
        )));
    };
    let mut binding = Binding::new(main);
    if let Some(notify) = host.notify() {
        binding = binding.with_notify(move |_| notify());
    }
    let mut instantiation = component.instantiate(&binding);
    Reply::pending(move || {
        let answer = instantiation.try_take()?;
        Some(answer.map(AuPlugin::new).map_err(|e| {
            let id = PluginId::Au(id);
            error_map::au(format!("load: `{id}` could not be created"), e)
        }))
    })
}
