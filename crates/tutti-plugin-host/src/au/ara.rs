//! ARA on an Audio Unit, through `tutti-ara`'s glue.

use tutti_ara::{DocumentController, Error, ExtensionInstance, Factory, PlaybackRenderer, Roles};
use tutti_rt_main_thread::MainThreadMarker;

use crate::ara::AraPlugin;
use crate::au::AuPlugin;

impl AraPlugin for AuPlugin {
    fn ara_factory(&self, _: MainThreadMarker) -> Result<Option<Factory>, Error> {
        tutti_ara::au::factory(&self.unit)
    }

    fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Result<ExtensionInstance, Error> {
        tutti_ara::au::bind(&mut self.unit, document, known, assigned)
    }

    fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        tutti_ara::au::playback_renderer(bound, &mut self.unit)
    }
}
