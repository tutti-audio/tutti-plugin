//! The presets an Audio Unit comes with.

use objc2_foundation::{NSDate, NSRunLoop};
use tutti_au::{Component, ComponentId, Error, FourCc, Host, Inactive, Plugin};
use tutti_plugin_db::{AuId, FailureKind, IoKind};
use tutti_plugin_types::PresetLocation;
use tutti_rt_main_thread::MainThreadMarker;

use super::{Described, Library, failed, failed_with_message};
use crate::plugin_files::presets::{Crawl, Found};
use crate::{Preset, Presets};

/// How long the run loop turns before the answer is looked for again, in seconds.
const TURN: f64 = 0.01;

/// Has the system make the unit, reads the names of its presets and keeps it.
pub(super) fn list_presets(id: AuId, crawl: &Crawl, main: MainThreadMarker) -> Described<Presets> {
    let component = Component::find(ComponentId {
        kind: FourCc::new(id.kind),
        subtype: FourCc::new(id.subtype),
        manufacturer: FourCc::new(id.manufacturer),
    });
    let Some(component) = component else {
        return Described::without_library(failed_with_message(
            FailureKind::Io(IoKind::NotFound),
            "the system has no such Audio Unit",
        ));
    };
    match instantiate(&component, main) {
        Ok(unit) => {
            let mut found = Found::new(crawl);
            read(&unit, &mut found);
            Described::with_library(Ok(found.into_presets()), Library::Au(unit))
        }
        Err(error) => Described::without_library(failed(FailureKind::Refused, &error)),
    }
}

/// Waits for the unit, turning the main thread's run loop, on which the system may make it. A unit that never comes is
/// ended with this process, at the attempt's limit.
fn instantiate(component: &Component, main: MainThreadMarker) -> Result<Plugin<Inactive>, Error> {
    let mut instantiation = component.instantiate(&Host::new(main));
    loop {
        if let Some(unit) = instantiation.try_take() {
            return unit;
        }
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(TURN));
    }
}

fn read(unit: &Plugin<Inactive>, found: &mut Found<'_>) {
    for preset in unit.factory_presets() {
        if found.is_full() {
            return;
        }
        found.add(Preset {
            name: preset.name,
            location: PresetLocation::Plugin,
            key: Some(preset.number.to_string()),
            plugins: vec![found.crawl.plugin.clone()],
            creators: Vec::new(),
            description: None,
            features: Vec::new(),
            soundpack: None,
            factory: true,
            user: false,
            demo: false,
            favorite: false,
        });
    }
}
