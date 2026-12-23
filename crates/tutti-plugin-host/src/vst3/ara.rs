//! ARA on a VST 3 plugin, through `tutti-ara`'s glue.

use tutti_ara::{DocumentController, Error, ExtensionInstance, Factory, PlaybackRenderer, Roles};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_vst3::{Inactive, Plugin};

use crate::ara::AraPlugin;

impl AraPlugin for Plugin<Inactive> {
    fn ara_factory(&self, main: MainThreadMarker) -> Result<Option<Factory>, Error> {
        tutti_ara::vst3::factory(main, self)
    }

    fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Result<ExtensionInstance, Error> {
        tutti_ara::vst3::bind(self, document, known, assigned)
    }

    fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        tutti_ara::vst3::playback_renderer(bound, self)
    }
}
