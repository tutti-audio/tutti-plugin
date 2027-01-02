//! Loading an Audio Unit, which the system finds by its id.

use std::task::Poll;

use tutti_au::{AudioUnitProcess as Asked, Component, ComponentId, FourCc, Host as Binding};
use tutti_plugin_db::AuId;
use tutti_plugin_types::{Error, ErrorKind, Host, Reply};
use tutti_rt_main_thread::MainThreadMarker;

use crate::AudioUnitProcess;
use crate::au::AuPlugin;
use crate::au::error_map;
use crate::au::plugin::CompletionWaker;

/// Asks the system for the unit `id`, in the process asked for. The answer comes while the main
/// thread's run loop turns.
pub(crate) fn load(
    main: MainThreadMarker,
    id: AuId,
    host: &Host,
    process: AudioUnitProcess,
) -> Reply<AuPlugin> {
    let component = ComponentId {
        kind: FourCc::new(id.kind),
        subtype: FourCc::new(id.subtype),
        manufacturer: FourCc::new(id.manufacturer),
    };
    let Some(component) = Component::find(component) else {
        return Reply::ready(Err(Error::new(
            ErrorKind::NotFound,
            "load: the system has no such Audio Unit",
        )));
    };
    // The system's completions raise the notify function, from whichever thread they run on.
    let completion = CompletionWaker::default();
    let completed = completion.clone();
    let notify = host.notify();
    let notify_of_completion = notify.clone();
    // Notices come from a thread that renders too, and wake the app alone. The completion waker
    // takes a lock, so it is on the completions, which never come from one.
    let binding = Binding::new(main)
        .with_notify(move |_| {
            if let Some(notify) = &notify {
                notify();
            }
        })
        .with_completion(move |_| {
            completed.wake();
            if let Some(notify) = &notify_of_completion {
                notify();
            }
        });
    let is_separate_asked = process == AudioUnitProcess::Separate;
    let asked = match process {
        AudioUnitProcess::SystemDefault => Asked::SystemDefault,
        AudioUnitProcess::Separate => Asked::Separate,
    };
    let mut instantiation = component.instantiate_in(&binding, asked);
    crate::reply::on_main_thread(move |cx| {
        // Before it is looked at, so that a completion meanwhile wakes.
        completion.register(cx.waker());
        let Some(answer) = instantiation.try_take() else {
            return Poll::Pending;
        };
        Poll::Ready(match answer {
            // Dropped here: its sound would run in this process.
            Ok(unit) if is_separate_asked && unit.is_loaded_in_process() => Err(Error::new(
                ErrorKind::LoadedInProcess,
                "load: the system loaded the Audio Unit in this process",
            )),
            Ok(unit) => Ok(AuPlugin::new(unit, completion.clone())),
            Err(e) => Err(error_map::au(
                "load: the Audio Unit could not be created",
                e,
            )),
        })
    })
}
