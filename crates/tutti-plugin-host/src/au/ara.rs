//! ARA on an Audio Unit: not yet there, as `tutti-ara` has no glue for the format.

use tutti_ara::{DocumentController, Error, ExtensionInstance, Factory, PlaybackRenderer, Roles};
use tutti_rt_main_thread::MainThreadMarker;

use crate::ara::AraPlugin;
use crate::au::AuPlugin;

fn unsupported() -> Error {
    Error::new(
        tutti_ara::ErrorKind::Unsupported,
        "ARA is not offered for an Audio Unit",
    )
}

impl AraPlugin for AuPlugin {
    fn ara_factory(&self, _: MainThreadMarker) -> Result<Option<Factory>, Error> {
        Err(unsupported())
    }

    fn bind_ara(
        &mut self,
        _: &DocumentController,
        _: Roles,
        _: Roles,
    ) -> Result<ExtensionInstance, Error> {
        Err(unsupported())
    }

    fn ara_playback_renderer<'a>(
        &'a mut self,
        _: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        Err(unsupported())
    }
}
