//! Loading an Audio Unit, which the system finds by its id.

use std::task::Poll;

use tutti_au::{Component, ComponentId, FourCc, Host as Binding};
use tutti_plugin_db::{AuId, PluginId};
use tutti_plugin_types::{Error, ErrorKind, Host, Reply};
use tutti_rt_main_thread::MainThreadMarker;

use crate::au::AuPlugin;
use crate::au::error_map;
use crate::au::plugin::CompletionWaker;

/// Asks the system for the unit `id`. The answer comes while the main thread's run loop turns.
pub(crate) fn load(main: MainThreadMarker, id: AuId, host: &Host) -> Reply<AuPlugin> {
    let component = ComponentId {
        kind: FourCc::new(id.kind),
        subtype: FourCc::new(id.subtype),
        manufacturer: FourCc::new(id.manufacturer),
    };
    let Some(component) = Component::find(component) else {
        return Reply::ready(Err(Error::new(
            ErrorKind::NotFound,
            format!("load: the system has no Audio Unit `{id}`"),
        )));
    };
    // The system's completions raise the notify function, from whichever thread they run on.
    let completion = CompletionWaker::default();
    let completed = completion.clone();
    let notify = host.notify();
    let binding = Binding::new(main).with_notify(move |_| {
        completed.wake();
        if let Some(notify) = &notify {
            notify();
        }
    });
    let mut instantiation = component.instantiate(&binding);
    crate::reply::on_main_thread(move |cx| {
        // Before it is looked at, so that a completion meanwhile wakes.
        completion.register(cx.waker());
        let Some(answer) = instantiation.try_take() else {
            return Poll::Pending;
        };
        let answer = answer.map(|unit| AuPlugin::new(unit, completion.clone()));
        Poll::Ready(answer.map_err(|e| {
            let id = PluginId::Au(id);
            error_map::au(format!("load: `{id}` could not be created"), e)
        }))
    })
}
